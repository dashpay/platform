//! The wallet secret the key derivation bindings take: a BIP39 seed, or the mnemonic it is made
//! from, read from an options object, with every copy wiped on drop. Shared by the bindings that
//! derive keys from a wallet's seed; the derivations themselves are the SDK's.

use crate::error::WasmSdkError;
use dash_sdk::dpp::dashcore::Network;
use dash_sdk::dpp::key_wallet::Mnemonic;
use wasm_bindgen::prelude::*;
use wasm_dpp2::utils::{
    try_from_options_optional_with, try_from_options_with, try_to_bytes, try_to_string, try_to_u32,
};
use wasm_dpp2::NetworkWasm;
use zeroize::Zeroizing;

#[wasm_bindgen(typescript_custom_section)]
const WALLET_SEED_SOURCE_TS: &'static str = r#"
/**
 * The secret a wallet's keys are derived from: its 64 byte BIP39 seed, or the mnemonic (with
 * its passphrase, if any) the seed is made from. Give one of the two.
 *
 * The SDK wipes its own copies of either once it has used them. It cannot wipe a JavaScript
 * string, so a mnemonic stays in the JavaScript heap until the engine collects it; an app that
 * holds the seed should pass the seed, and clear its own `Uint8Array` when done
 * (`seed.fill(0)`).
 */
export type WalletSeedSource =
  | { seed: Uint8Array; mnemonic?: undefined; passphrase?: undefined }
  | { mnemonic: string; passphrase?: string; seed?: undefined };
"#;

/// The 64 byte BIP39 seed of the options' `seed`, or of their `mnemonic` and `passphrase`.
/// Exactly one of `seed` and `mnemonic` must be given. Every copy made here is wiped on drop.
pub(crate) fn seed_from_options(options: &JsValue) -> Result<Zeroizing<[u8; 64]>, WasmSdkError> {
    let seed = try_from_options_optional_with(options, "seed", |value| {
        try_to_bytes(value, "seed").map(Zeroizing::new)
    })?;
    let mnemonic = try_from_options_optional_with(options, "mnemonic", |value| {
        try_to_string(value, "mnemonic").map(Zeroizing::new)
    })?;
    let passphrase = try_from_options_optional_with(options, "passphrase", |value| {
        try_to_string(value, "passphrase").map(Zeroizing::new)
    })?;
    match (seed, mnemonic) {
        (Some(seed), None) => {
            if passphrase.is_some() {
                return Err(WasmSdkError::invalid_argument(
                    "a passphrase goes with a mnemonic; a seed already includes it",
                ));
            }
            let mut fixed = Zeroizing::new([0u8; 64]);
            if seed.len() != fixed.len() {
                return Err(WasmSdkError::invalid_argument(format!(
                    "a BIP39 seed has 64 bytes, this one has {}",
                    seed.len()
                )));
            }
            fixed.copy_from_slice(&seed);
            Ok(fixed)
        }
        (None, Some(mnemonic)) => seed_of_mnemonic(
            &mnemonic,
            passphrase.as_deref().map(String::as_str).unwrap_or(""),
        ),
        (Some(_), Some(_)) => Err(WasmSdkError::invalid_argument(
            "give either a seed or a mnemonic, not both",
        )),
        (None, None) => Err(WasmSdkError::invalid_argument(
            "a seed or a mnemonic is required",
        )),
    }
}

/// The 64 byte BIP39 seed of `phrase` and `passphrase`, as key-wallet makes it for every Dash
/// wallet (`Mnemonic::from_phrase`): the phrase is normalized into a buffer that is wiped, and
/// its wordlist is the first one whose words and checksum it matches, so a phrase another
/// client accepts (a composed French phrase, words two Chinese wordlists share) gives the same
/// seed here. The seed is wiped on drop.
pub(crate) fn seed_of_mnemonic(
    phrase: &str,
    passphrase: &str,
) -> Result<Zeroizing<[u8; 64]>, WasmSdkError> {
    let mnemonic = Mnemonic::from_phrase(phrase)
        .map_err(|e| WasmSdkError::invalid_argument(format!("Invalid mnemonic phrase: {e}")))?;
    Ok(mnemonic.to_seed(passphrase))
}

/// The options' `network`.
pub(crate) fn network_from_options(options: &JsValue) -> Result<Network, WasmSdkError> {
    Ok(try_from_options_with(options, "network", |value| NetworkWasm::try_from(value))?.into())
}

/// The options' integer property `name`.
pub(crate) fn u32_from_options(options: &JsValue, name: &str) -> Result<u32, WasmSdkError> {
    Ok(try_from_options_with(options, name, |value| {
        try_to_u32(value, name)
    })?)
}
