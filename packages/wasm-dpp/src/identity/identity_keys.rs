//! Bindings a wallet needs to make the keys of an identity: the private key of a post-quantum
//! identity key, derived from the wallet's BIP39 seed in key-wallet's Dash hardened tree, the
//! public key data of a private key, the protocol version a key type exists from, and dpp's
//! check of the keys an identity create or update adds.
//!
//! The derivation is key-wallet's (`key_wallet::derivation_hardened`), the one the Rust wallet
//! (`rs-platform-wallet`) uses, so one mnemonic gives the same keys in every client. These
//! functions convert their arguments and results; dpp and key-wallet decide.

use dpp::dashcore::Network;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::key_wallet::bip32::ChildIndex;
use dpp::key_wallet::derivation_hardened;
use dpp::key_wallet::dip9::{HardenedKeyPath, HardenedKeyType};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use wasm_bindgen::prelude::*;

use crate::identity::IdentityPublicKeyWasm;
use crate::utils::generic_of_js_val;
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

/// The level of key-wallet's hardened tree a key type is derived under. A key type that is
/// not derived there (the secp256k1 and BLS keys, which BIP32 derives, and the ML-KEM and
/// script hash keys) has none.
fn hardened_key_type(key_type: KeyType) -> Option<HardenedKeyType> {
    match key_type {
        KeyType::ML_DSA_65 => Some(HardenedKeyType::MlDsa65),
        KeyType::SLH_DSA_SHA2_128S => Some(HardenedKeyType::SlhDsaSha2128s),
        KeyType::ML_DSA_65_HASH256 => Some(HardenedKeyType::MlDsa65Hash256),
        KeyType::ECDSA_SECP256K1
        | KeyType::BLS12_381
        | KeyType::ECDSA_HASH160
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024 => None,
    }
}

fn child_index(value: f64, name: &str) -> Result<ChildIndex, JsValue> {
    let value = u32_from_number(value, name)?;
    ChildIndex::new(value).map_err(|e| JsError::new(&format!("invalid {name} {value}: {e}")).into())
}

/// Derives the private key of the identity key of `keyType` at `identityIndex` and `keyIndex`
/// from a wallet's 64 byte BIP39 seed, as key-wallet does
/// (`derivation_hardened::derive_private_key` at
/// `HardenedKeyPath::identity_authentication`, `m/9'/coin_type'/5'/0'/key_type'/identity_index'/key_index'`
/// in the Dash hardened tree). The result is the 32 byte seed dpp signs with.
///
/// Only the key types key-wallet derives in the hardened tree are taken: `ML_DSA_65`,
/// `SLH_DSA_SHA2_128S` and `ML_DSA_65_HASH256`. A secp256k1 identity key is derived with BIP32,
/// which needs no seed.
///
/// @param seed - The wallet's BIP39 seed, 64 bytes
/// @param network - `mainnet`, `testnet`, `devnet` or `regtest`
/// @param keyType - The identity key's type
/// @param identityIndex - The index of the identity in the wallet
/// @param keyIndex - The index of the key in the identity
#[wasm_bindgen(js_name = deriveHardenedIdentityPrivateKey)]
pub fn derive_hardened_identity_private_key(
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
    let network = network_from_name(network)?;
    let key_type = key_type_from_number(key_type)?;
    let hardened_type = hardened_key_type(key_type).ok_or_else(|| {
        JsError::new(&format!(
            "{key_type} identity keys are not derived in the hardened tree"
        ))
    })?;
    let path = HardenedKeyPath::identity_authentication(
        network,
        hardened_type,
        child_index(identity_index, "identityIndex")?,
        child_index(key_index, "keyIndex")?,
    );
    let private_key = derivation_hardened::derive_private_key(seed, &path)
        .map_err(|e| JsError::new(&format!("could not derive the {key_type} key: {e}")))?;

    Ok(private_key.to_vec())
}

/// Returns the data an identity holds for the key of `keyType` whose private key is
/// `privateKey` (dpp's `KeyType::public_key_data_from_private_key_slice`): the compressed
/// public key of a secp256k1 key, the public key of an `ML_DSA_65` or `SLH_DSA_SHA2_128S` key,
/// the hash of a hash key.
///
/// @param keyType - The identity key's type
/// @param privateKey - The private key: 32 bytes, or the 64 byte seed of an ML-KEM key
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

/// Checks the keys an identity create (`inCreateIdentity`) or an identity update adds as
/// Platform at `protocolVersion` checks their structure
/// (`IdentityPublicKeyInCreation::validate_identity_public_keys_structure`), so a caller can
/// refuse keys before it pays for anything.
///
/// @param publicKeys - The keys, `IdentityPublicKey` instances; they stay usable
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
        .map(|key| {
            let key: IdentityPublicKey =
                generic_of_js_val::<IdentityPublicKeyWasm>(&key, "IdentityPublicKey")?
                    .clone()
                    .into();
            Ok(IdentityPublicKeyInCreation::from(key))
        })
        .collect::<Result<Vec<_>, JsValue>>()?;

    let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
        &keys,
        in_create_identity,
        platform_version,
    )
    .map_err(|e| JsError::new(&format!("could not check the identity keys: {e}")))?;

    Ok(result.map(|_| JsValue::undefined()).into())
}
