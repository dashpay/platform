//! Bindings a wallet needs to make the keys of an identity: the private key of a post-quantum
//! or composite identity key, derived from the wallet's BIP39 seed in key-wallet's Dash hardened
//! tree, the
//! public key data of a private key, the protocol version a key type exists from, whether a key
//! type carries a proof of possession, and dpp's check of the keys an identity create or update
//! adds.
//!
//! dpp decides every one of these; the derivation is dpp's
//! `hardened_derivation::derive_hardened_identity_private_key`, which the Rust wallet
//! (`rs-platform-wallet`) uses too, so one mnemonic gives the same keys in every client. These
//! functions only convert their arguments, results and errors.

use dpp::dashcore::Network;
use dpp::identity::identity_public_key::hardened_derivation::derive_hardened_identity_private_key;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use js_sys::Uint8Array;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::validation::ValidationResultWasm;

/// The network a private key is turned into its public key data with. A private key gives the
/// same public key on every network, so the result does not depend on it.
const PUBLIC_KEY_DATA_NETWORK: Network = Network::Mainnet;

/// The JavaScript number `value` as a `u32`. The numbers these bindings take are `f64` at the
/// boundary: wasm-bindgen would reduce a number passed as a `u32` modulo 2^32 (`4294967296`
/// becomes `0`, `-1` becomes `4294967295`), so an out-of-range index would select another key
/// instead of being refused.
fn u32_from_number(value: f64, name: &str) -> Result<u32, JsValue> {
    if value.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&value) {
        // In range and whole, so the conversion is exact.
        Ok(value as u32)
    } else {
        Err(JsError::new(&format!(
            "{name} must be an integer from 0 to {}, got {value}",
            u32::MAX
        ))
        .into())
    }
}

fn key_type_from_number(key_type: f64) -> Result<KeyType, JsValue> {
    let number = u32_from_number(key_type, "keyType")?;
    u8::try_from(number)
        .map_err(|_| anyhow::anyhow!("unrecognized key type: {number}"))
        .and_then(KeyType::try_from)
        .map_err(|e| JsError::new(&e.to_string()).into())
}

/// A dpp error as a JavaScript `Error`, with the message of a `Generic` error unwrapped.
fn protocol_error(error: ProtocolError) -> JsValue {
    let message = match error {
        ProtocolError::Generic(message) => message,
        other => other.to_string(),
    };
    JsError::new(&message).into()
}

fn network_from_name(network: &str) -> Result<Network, JsValue> {
    match network {
        "mainnet" => Ok(Network::Mainnet),
        "testnet" => Ok(Network::Testnet),
        "devnet" => Ok(Network::Devnet),
        "regtest" => Ok(Network::Regtest),
        other => Err(JsError::new(&format!(
            "unknown network '{other}', expected mainnet, testnet, devnet or regtest"
        ))
        .into()),
    }
}

/// Derives the private key of the identity key of `keyType` at `identityIndex` and `keyIndex`
/// from a wallet's 64 byte BIP39 seed: dpp's `derive_hardened_identity_private_key`, which
/// decides which key types the Dash hardened tree derives and at which path
/// (`m/9'/coin_type'/5'/0'/key_type'/identity_index'/key_index'`). The result is the private
/// key in the form dpp takes it: the 32 byte seed of an `ML_DSA_65`, `SLH_DSA_SHA2_128S`,
/// `ML_DSA_65_HASH256` or `ML_DSA_44` key, the 64 byte seed of an `ML_KEM_768` or `ML_KEM_1024` key, the 112
/// bytes of an `ML_KEM_768_ECDH_P384` key (the ML-KEM seed, then the P-384 scalar), or the 80
/// bytes of an `ML_DSA_65_ECDSA_P384` key (the ML-DSA-65 seed, then the P-384 scalar).
///
/// dpp derives those key types there and refuses the others: a secp256k1 identity key is
/// derived with BIP32, which needs no seed, and an `ECDSA_P384` key in key-wallet's P-384 tree,
/// which this binding does not reach. An `ML_DSA_65_ECDSA_P384_HASH256` key is refused too: the
/// tree has no branch for it.
///
/// @param seed - The wallet's BIP39 seed, 64 bytes
/// @param network - `mainnet`, `testnet`, `devnet` or `regtest`
/// @param keyType - The identity key's type
/// @param identityIndex - The index of the identity in the wallet, an integer below 2^31
/// @param keyIndex - The index of the key in the identity, an integer below 2^31
#[wasm_bindgen(js_name = deriveHardenedIdentityPrivateKey)]
pub fn derive_hardened_identity_private_key_wasm(
    seed: &[u8],
    network: &str,
    #[wasm_bindgen(js_name = "keyType")] key_type: f64,
    #[wasm_bindgen(js_name = "identityIndex")] identity_index: f64,
    #[wasm_bindgen(js_name = "keyIndex")] key_index: f64,
) -> Result<Vec<u8>, JsValue> {
    let seed: &[u8; 64] = seed.try_into().map_err(|_| {
        JsError::new(&format!(
            "a BIP39 seed has 64 bytes, this one has {}",
            seed.len()
        ))
    })?;
    let private_key = derive_hardened_identity_private_key(
        seed,
        network_from_name(network)?,
        key_type_from_number(key_type)?,
        u32_from_number(identity_index, "identityIndex")?,
        u32_from_number(key_index, "keyIndex")?,
    )
    .map_err(protocol_error)?;

    Ok(private_key.to_vec())
}

/// Returns the data an identity holds for the key of `keyType` whose private key is
/// `privateKey` (dpp's `KeyType::public_key_data_from_private_key_slice`): the compressed
/// public key of a secp256k1 key, the public key of an `ML_DSA_65`, `ML_DSA_44` or
/// `SLH_DSA_SHA2_128S` key, the hash of a hash key.
///
/// @param keyType - The identity key's type
/// @param privateKey - The private key: 32 bytes, the 64 byte seed of an ML-KEM key, the 48 byte
///   scalar of an `ECDSA_P384` key, the 80 bytes of an `ML_DSA_65_ECDSA_P384` or
///   `ML_DSA_65_ECDSA_P384_HASH256` key, or the 112
///   bytes of an `ML_KEM_768_ECDH_P384` key
#[wasm_bindgen(js_name = publicKeyDataFromPrivateKey)]
pub fn public_key_data_from_private_key(
    #[wasm_bindgen(js_name = "keyType")] key_type: f64,
    #[wasm_bindgen(js_name = "privateKey")] private_key: &[u8],
) -> Result<Vec<u8>, JsValue> {
    let key_type = key_type_from_number(key_type)?;
    key_type
        .public_key_data_from_private_key_slice(private_key, PUBLIC_KEY_DATA_NETWORK)
        .map_err(|e| {
            JsError::new(&format!(
                "could not compute the {key_type} public key data: {e}"
            ))
            .into()
        })
}

/// Returns the protocol version the key type exists from (dpp's
/// `KeyType::initial_protocol_version`): a network at an earlier version refuses keys of the
/// type.
///
/// @param keyType - The key type
#[wasm_bindgen(js_name = getKeyTypeInitialProtocolVersion)]
pub fn get_key_type_initial_protocol_version(
    #[wasm_bindgen(js_name = "keyType")] key_type: f64,
) -> Result<u32, JsValue> {
    Ok(key_type_from_number(key_type)?.initial_protocol_version())
}

/// Whether keys of the type are unique (dpp's `KeyType::is_unique_key_type`). It is also dpp's
/// rule for which keys an identity create or update adds with a proof of possession: a key of
/// a unique type is signed with its own private key, a key of any other type (a hash key, an
/// ML-KEM key) carries none, and Platform refuses one that does.
///
/// @param keyType - The key type
#[wasm_bindgen(js_name = isUniqueKeyType)]
pub fn is_unique_key_type(
    #[wasm_bindgen(js_name = "keyType")] key_type: f64,
) -> Result<bool, JsValue> {
    Ok(key_type_from_number(key_type)?.is_unique_key_type())
}

/// Checks the keys an identity create (`inCreateIdentity`) or an identity update adds as
/// Platform at `protocolVersion` checks their structure
/// (`IdentityPublicKeyInCreation::validate_identity_public_keys_structure`), so a caller can
/// refuse keys before it pays for anything. A disabled key is refused too: the transition would
/// register it enabled.
///
/// The keys are given serialized, as `IdentityPublicKey#toBuffer()` gives them, one key per
/// element, and decoded here with dpp's exact decoder, which refuses bytes left over after the
/// key, so a key object of another wasm module cannot be mistaken for one of this module and
/// every byte given is checked.
///
/// @param publicKeys - The serialized keys, each a `Uint8Array`
/// @param inCreateIdentity - Whether the keys are those of a new identity
/// @param protocolVersion - The protocol version to check at
#[wasm_bindgen(js_name = validateIdentityPublicKeysStructure)]
pub fn validate_identity_public_keys_structure(
    #[wasm_bindgen(js_name = "publicKeys")] public_keys: js_sys::Array,
    #[wasm_bindgen(js_name = "inCreateIdentity")] in_create_identity: bool,
    #[wasm_bindgen(js_name = "protocolVersion")] protocol_version: f64,
) -> Result<ValidationResultWasm, JsValue> {
    let protocol_version = u32_from_number(protocol_version, "protocolVersion")?;
    let platform_version =
        PlatformVersion::get(protocol_version).map_err(|e| JsError::new(&e.to_string()))?;
    let keys = public_keys
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let bytes = value.dyn_into::<Uint8Array>().map_err(|_| {
                JsError::new(&format!(
                    "public key {index} is not serialized key bytes (IdentityPublicKey#toBuffer())"
                ))
            })?;
            let key = IdentityPublicKey::deserialize_from_bytes_untrusted_exact(&bytes.to_vec())
                .map_err(|e| JsError::new(&format!("public key {index} cannot be decoded: {e}")))?;
            Ok(key)
        })
        .collect::<Result<Vec<_>, JsValue>>()?;
    let keys = match IdentityPublicKeyInCreation::from_enabled_keys(&keys) {
        Ok(keys) => keys,
        Err(ProtocolError::PublicKeyIsDisabledError(error)) => {
            let result = SimpleConsensusValidationResult::new_with_error(error.into());
            return Ok(result.map(|_| JsValue::undefined()).into());
        }
        Err(e) => {
            return Err(JsError::new(&format!("could not check the identity keys: {e}")).into())
        }
    };

    let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
        &keys,
        in_create_identity,
        platform_version,
    )
    .map_err(|e| JsError::new(&format!("could not check the identity keys: {e}")))?;

    Ok(result.map(|_| JsValue::undefined()).into())
}
