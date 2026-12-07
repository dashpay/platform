//! Key derivation functionality for HD wallets
//!
//! Implements BIP32, BIP39, and BIP44 standards for hierarchical deterministic key derivation

use crate::error::WasmSdkError;
use crate::impl_wasm_serde_conversions;
use crate::queries::utils::{deserialize_query_with_default, deserialize_required_query};
use crate::sdk::WasmSdk;
use crate::wallet::seed_source::{
    mnemonic_from_options, options_without_secrets, secret_string, seed_of_mnemonic,
};
use bip39::{Language, Mnemonic};
use dash_sdk::dpp::dashcore;
use dash_sdk::dpp::key_wallet::bip32::{
    ChildNumber, DerivationPath as BIP32DerivationPath, ExtendedPrivKey as BIP32ExtendedPrivKey,
    ExtendedPubKey as BIP32ExtendedPubKey,
};
use dash_sdk::dpp::key_wallet::Mnemonic as KeyWalletMnemonic;
use js_sys::{JsString, Uint8Array};
use rand::{thread_rng, RngCore};
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use wasm_bindgen::prelude::*;
use wasm_dpp2::NetworkWasm;
use zeroize::Zeroizing;

// TypeScript option bags (module scope) for wallet derivation helpers
#[wasm_bindgen(typescript_custom_section)]
const GENERATE_MNEMONIC_PARAMS_TS: &'static str = r#"
export interface GenerateMnemonicParams {
  wordCount?: number;
  languageCode?: string;
}
"#;
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "GenerateMnemonicParams")]
    pub type GenerateMnemonicParamsJs;
}

#[wasm_bindgen(typescript_custom_section)]
const DERIVE_FROM_SEED_PHRASE_OPTS_TS: &'static str = r#"
export interface DeriveKeyFromSeedPhraseParams {
  mnemonic: string;
  passphrase?: string;
  network: string;
}
"#;
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DeriveKeyFromSeedPhraseParams")]
    pub type DeriveKeyFromSeedPhraseParamsJs;
}

#[wasm_bindgen(typescript_custom_section)]
const DERIVE_FROM_SEED_WITH_PATH_OPTS_TS: &'static str = r#"
export interface DeriveKeyFromSeedWithPathParams {
  mnemonic: string;
  passphrase?: string;
  path: string;
  network: string;
}
"#;
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DeriveKeyFromSeedWithPathParams")]
    pub type DeriveKeyFromSeedWithPathParamsJs;
}

// Inputs parsed from options (module scope)
#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerateMnemonicInput {
    #[serde(default)]
    word_count: Option<u32>,
    #[serde(default)]
    language_code: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeriveFromSeedPhraseInput {
    network: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeriveFromSeedWithPathInput {
    path: String,
    network: String,
}
/// Dash coin type for BIP44 (mainnet)
pub const DASH_COIN_TYPE: u32 = 5;
/// Testnet coin type for BIP44
pub const TESTNET_COIN_TYPE: u32 = 1;

/// DIP9 feature type for Dash-specific derivation
pub const DIP9_FEATURE_TYPE: u32 = 9;

/// DIP13 purpose - should be 9 as per DIP9, not 13
pub const DIP13_PURPOSE: u32 = 9;
/// DIP13 feature for identity keys
pub const DIP13_IDENTITY_FEATURE: u32 = 5;

/// Standard BIP44 derivation path for Dash
/// m/44'/5'/account'/change/index for mainnet
/// m/44'/1'/account'/change/index for testnet
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DerivationPath {
    purpose: u32,
    coin_type: u32,
    account: u32,
    change: u32,
    index: u32,
}

impl DerivationPath {
    /// Create a new BIP44 derivation path for Dash mainnet
    pub fn new_bip44_mainnet(account: u32, change: u32, index: u32) -> Self {
        Self {
            purpose: 44,
            coin_type: DASH_COIN_TYPE,
            account,
            change,
            index,
        }
    }

    /// Create a new BIP44 derivation path for testnet
    pub fn new_bip44_testnet(account: u32, change: u32, index: u32) -> Self {
        Self {
            purpose: 44,
            coin_type: TESTNET_COIN_TYPE,
            account,
            change,
            index,
        }
    }

    /// Create a new DIP9 derivation path for Dash mainnet
    pub fn new_dip9_mainnet(feature_type: u32, account: u32, index: u32) -> Self {
        Self {
            purpose: DIP9_FEATURE_TYPE,
            coin_type: DASH_COIN_TYPE,
            account: feature_type,
            change: account,
            index,
        }
    }

    /// Create a new DIP9 derivation path for testnet
    pub fn new_dip9_testnet(feature_type: u32, account: u32, index: u32) -> Self {
        Self {
            purpose: DIP9_FEATURE_TYPE,
            coin_type: TESTNET_COIN_TYPE,
            account: feature_type,
            change: account,
            index,
        }
    }

    /// Convert to string representation (e.g., "m/44'/5'/0'/0/0")
    #[allow(clippy::inherent_to_string)]
    pub fn to_string(&self) -> String {
        format!(
            "m/{}'/{}'/{}'/{}/{}",
            self.purpose, self.coin_type, self.account, self.change, self.index
        )
    }

    /// Parse from string representation
    pub fn from_string(path: &str) -> Result<DerivationPath, WasmSdkError> {
        let parts: Vec<&str> = path.trim_start_matches("m/").split('/').collect();
        if parts.len() != 5 {
            return Err(WasmSdkError::invalid_argument(
                "Invalid derivation path format",
            ));
        }

        let parse_hardened = |s: &str| -> Result<u32, WasmSdkError> {
            s.trim_end_matches('\'')
                .trim_end_matches('h')
                .parse::<u32>()
                .map_err(|_| WasmSdkError::invalid_argument("Invalid path component"))
        };

        Ok(DerivationPath {
            purpose: parse_hardened(parts[0])?,
            coin_type: parse_hardened(parts[1])?,
            account: parse_hardened(parts[2])?,
            change: parts[3]
                .parse()
                .map_err(|_| WasmSdkError::invalid_argument("Invalid change index"))?,
            index: parts[4]
                .parse()
                .map_err(|_| WasmSdkError::invalid_argument("Invalid address index"))?,
        })
    }
}

#[wasm_bindgen(js_name = "DerivationPathInfo", getter_with_clone)]
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DerivationPathWasm {
    pub path: String,
    pub purpose: u32,
    #[wasm_bindgen(js_name = "coinType")]
    pub coin_type: u32,
    pub account: u32,
    pub change: u32,
    pub index: u32,
}

impl From<DerivationPath> for DerivationPathWasm {
    fn from(path: DerivationPath) -> Self {
        Self {
            path: path.to_string(),
            purpose: path.purpose,
            coin_type: path.coin_type,
            account: path.account,
            change: path.change,
            index: path.index,
        }
    }
}

#[wasm_bindgen(getter_with_clone, js_name = "Dip13DerivationPathInfo")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dip13DerivationPathWasm {
    pub path: String,
    pub purpose: u32,
    #[wasm_bindgen(js_name = "coinType")]
    pub coin_type: u32,
    pub account: u32,
    pub description: String,
}

#[wasm_bindgen(getter_with_clone, js_name = "SeedPhraseKeyInfo")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedPhraseKeyInfoWasm {
    #[wasm_bindgen(js_name = "privateKeyWif")]
    pub private_key_wif: String,
    #[wasm_bindgen(js_name = "privateKeyHex")]
    pub private_key_hex: String,
    #[wasm_bindgen(js_name = "publicKey")]
    pub public_key: String,
    pub address: String,
    pub network: String,
}

#[wasm_bindgen(getter_with_clone, js_name = "PathDerivedKeyInfo")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PathDerivedKeyInfoWasm {
    pub path: String,
    #[wasm_bindgen(js_name = "privateKeyWif")]
    pub private_key_wif: String,
    #[wasm_bindgen(js_name = "privateKeyHex")]
    pub private_key_hex: String,
    #[wasm_bindgen(js_name = "publicKey")]
    pub public_key: String,
    pub address: String,
    pub network: String,
}

impl_wasm_serde_conversions!(DerivationPathWasm, DerivationPathInfo);
impl_wasm_serde_conversions!(Dip13DerivationPathWasm, Dip13DerivationPathInfo);
impl_wasm_serde_conversions!(SeedPhraseKeyInfoWasm, SeedPhraseKeyInfo);
impl_wasm_serde_conversions!(PathDerivedKeyInfoWasm, PathDerivedKeyInfo);

/// HD Key information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HDKeyInfo {
    /// The derivation path used
    pub path: String,
    /// The private key (if available)
    pub private_key: Option<String>,
    /// The public key
    pub public_key: String,
    /// The address
    pub address: String,
    /// Extended public key (xpub)
    pub xpub: Option<String>,
    /// Extended private key (xprv) - only if private key is available
    pub xprv: Option<String>,
}

#[wasm_bindgen]
impl WasmSdk {
    /// Generate a new mnemonic phrase
    #[wasm_bindgen(js_name = "generateMnemonic")]
    pub fn generate_mnemonic(
        params: Option<GenerateMnemonicParamsJs>,
    ) -> Result<String, WasmSdkError> {
        let GenerateMnemonicInput {
            word_count,
            language_code,
        } = deserialize_query_with_default(params, "generateMnemonic options")?;

        let words = word_count.unwrap_or(12);

        // Validate word count and calculate entropy bytes
        let entropy_bytes = match words {
            12 => 16, // 128 bits
            15 => 20, // 160 bits
            18 => 24, // 192 bits
            21 => 28, // 224 bits
            24 => 32, // 256 bits
            _ => {
                return Err(WasmSdkError::invalid_argument(
                    "Word count must be 12, 15, 18, 21, or 24",
                ))
            }
        };

        // Select language based on language code
        let language = match language_code.as_deref() {
            Some("en") | None => Language::English,
            Some("zh-cn") | Some("zh_CN") | Some("zh-Hans") => Language::SimplifiedChinese,
            Some("zh-tw") | Some("zh_TW") | Some("zh-Hant") => Language::TraditionalChinese,
            Some("cs") => Language::Czech,
            Some("fr") => Language::French,
            Some("it") => Language::Italian,
            Some("ja") => Language::Japanese,
            Some("ko") => Language::Korean,
            Some("pt") => Language::Portuguese,
            Some("es") => Language::Spanish,
            Some(code) => {
                return Err(WasmSdkError::invalid_argument(format!(
                    "Unsupported language code: {}. Supported: en, zh-cn, zh-tw, cs, fr, it, ja, ko, pt, es",
                    code
                )))
            }
        };

        // Generate random entropy
        let mut entropy = vec![0u8; entropy_bytes];
        thread_rng().fill_bytes(&mut entropy);

        // Create mnemonic from entropy
        let mnemonic = Mnemonic::from_entropy_in(language, &entropy)
            .map_err(|e| WasmSdkError::generic(format!("Failed to generate mnemonic: {}", e)))?;

        Ok(mnemonic.to_string())
    }

    /// Validate a mnemonic phrase. The phrase is read into a buffer wiped on drop
    /// (`seed_source::secret_string`).
    #[wasm_bindgen(js_name = "validateMnemonic")]
    pub fn validate_mnemonic(
        mnemonic: JsString,
        #[wasm_bindgen(js_name = "languageCode")] language_code: Option<String>,
    ) -> bool {
        let Ok(mnemonic) = secret_string(&mnemonic, "mnemonic") else {
            return false;
        };
        // If language is specified, validate in that language
        if let Some(code) = language_code {
            let language = match code.as_str() {
                "en" => Language::English,
                "zh-cn" | "zh_CN" | "zh-Hans" => Language::SimplifiedChinese,
                "zh-tw" | "zh_TW" | "zh-Hant" => Language::TraditionalChinese,
                "cs" => Language::Czech,
                "fr" => Language::French,
                "it" => Language::Italian,
                "ja" => Language::Japanese,
                "ko" => Language::Korean,
                "pt" => Language::Portuguese,
                "es" => Language::Spanish,
                _ => return false,
            };
            return Mnemonic::parse_in(language, mnemonic.as_str()).is_ok();
        }

        // Otherwise as every Dash wallet parses it (key-wallet's `Mnemonic::validate`), so a
        // phrase valid here is one the seed derivation takes
        KeyWalletMnemonic::validate(&mnemonic)
    }

    /// Derive a seed from a mnemonic phrase, as every Dash wallet derives it (key-wallet's
    /// `Mnemonic::from_phrase` and `to_seed`), so passing a phrase to a key derivation and
    /// passing its seed give the same keys. The phrase and the passphrase are read into
    /// buffers wiped on drop (`seed_source::secret_string`), and the seed is copied straight
    /// into JavaScript memory; the module's own copy is wiped.
    #[wasm_bindgen(js_name = "mnemonicToSeed")]
    pub fn mnemonic_to_seed(
        mnemonic: JsString,
        passphrase: Option<JsString>,
    ) -> Result<Uint8Array, WasmSdkError> {
        let mnemonic = secret_string(&mnemonic, "mnemonic")?;
        let passphrase = match passphrase {
            Some(passphrase) => secret_string(&passphrase, "passphrase")?,
            None => Zeroizing::default(),
        };
        let seed = seed_of_mnemonic(&mnemonic, &passphrase)?;
        Ok(Uint8Array::from(seed.as_slice()))
    }

    /// Derive a key from mnemonic phrase using BIP39/BIP44
    #[wasm_bindgen(js_name = "deriveKeyFromSeedPhrase")]
    pub fn derive_key_from_seed_phrase(
        params: DeriveKeyFromSeedPhraseParamsJs,
    ) -> Result<SeedPhraseKeyInfoWasm, WasmSdkError> {
        // The other options first, with serde, from a copy without the secrets; the secrets
        // last, into wiped buffers, so no other read runs while one is held.
        let options: JsValue = params.into();
        let DeriveFromSeedPhraseInput { network } = deserialize_required_query(
            options_without_secrets(&options)?,
            "Options object is required",
            "deriveKeyFromSeedPhrase options",
        )?;
        let (mnemonic, passphrase) = mnemonic_from_options(&options)?;
        // Get seed from mnemonic
        let seed = seed_of_mnemonic(&mnemonic, &passphrase)?;

        // For now, we'll use the first 32 bytes of the seed as the private key
        // Note: This is a simplified approach. Proper BIP32/BIP44 would use HD derivation
        // with the path m/44'/5'/0'/0/0 for Dash mainnet or m/44'/1'/0'/0/0 for testnet
        let key_bytes = if seed.len() >= 32 {
            &seed[0..32]
        } else {
            // This shouldn't happen with BIP39, but handle it just in case
            return Err(WasmSdkError::generic("Seed too short"));
        };

        let network_wasm = NetworkWasm::try_from(JsValue::from_str(&network))?;
        let net: dashcore::Network = network_wasm.into();

        // Create private key from seed bytes
        let key_array: [u8; 32] = key_bytes
            .try_into()
            .map_err(|_| WasmSdkError::invalid_argument("Seed must be 32 bytes"))?;
        let private_key = dashcore::PrivateKey::from_byte_array(&key_array, net)
            .map_err(|e| WasmSdkError::generic(format!("Failed to create private key: {}", e)))?;

        // Get public key
        let public_key = private_key.public_key();
        let public_key_bytes = public_key.inner.to_compressed();
        // Get address
        let address = dashcore::Address::p2pkh(&public_key, net);

        Ok(SeedPhraseKeyInfoWasm {
            private_key_wif: private_key.to_wif(),
            private_key_hex: hex::encode(key_bytes),
            public_key: hex::encode(public_key_bytes),
            address: address.to_string(),
            network,
        })
    }

    /// Derive a key from seed phrase with arbitrary path
    #[wasm_bindgen(js_name = "deriveKeyFromSeedWithPath")]
    pub fn derive_key_from_seed_with_path(
        params: DeriveKeyFromSeedWithPathParamsJs,
    ) -> Result<PathDerivedKeyInfoWasm, WasmSdkError> {
        use dash_sdk::dpp::key_wallet::{DerivationPath, ExtendedPrivKey};

        // The other options first, with serde, from a copy without the secrets; the secrets
        // last, into wiped buffers, so no other read runs while one is held.
        let options: JsValue = params.into();
        let DeriveFromSeedWithPathInput { path, network } = deserialize_required_query(
            options_without_secrets(&options)?,
            "Options object is required",
            "deriveKeyFromSeedWithPath options",
        )?;
        let (mnemonic, passphrase) = mnemonic_from_options(&options)?;

        // Get seed from mnemonic
        let seed = seed_of_mnemonic(&mnemonic, &passphrase)?;

        let network_wasm = NetworkWasm::try_from(JsValue::from_str(&network))?;
        let net: dashcore::Network = network_wasm.into();

        // Parse derivation path
        let derivation_path = DerivationPath::from_str(&path).map_err(|e| {
            WasmSdkError::invalid_argument(format!("Invalid derivation path: {}", e))
        })?;

        // Create master extended private key from seed
        let master_key = ExtendedPrivKey::new_master(net, seed.as_slice())
            .map_err(|e| WasmSdkError::generic(format!("Failed to create master key: {}", e)))?;

        // Derive the key at the specified path
        let derived_key = master_key
            .derive_priv(&derivation_path)
            .map_err(|e| WasmSdkError::generic(format!("Failed to derive key: {}", e)))?;

        // In v0.40-dev, ExtendedPrivKey might have a different structure
        // Create a PrivateKey from the derived key
        let private_key = dashcore::PrivateKey::new(derived_key.private_key.clone(), net);

        // Get public key
        let public_key = private_key.public_key();

        // Get address
        let address = dashcore::Address::p2pkh(&public_key, net);

        Ok(PathDerivedKeyInfoWasm {
            path,
            private_key_wif: private_key.to_wif(),
            private_key_hex: hex::encode(private_key.inner.to_bytes().as_slice()),
            public_key: hex::encode(public_key.to_bytes()),
            address: address.to_string(),
            network,
        })
    }

    /// Create a BIP44 mainnet derivation path
    #[wasm_bindgen(js_name = "derivationPathBip44Mainnet")]
    pub fn derivation_path_bip44_mainnet(
        account: u32,
        change: u32,
        index: u32,
    ) -> DerivationPathWasm {
        DerivationPathWasm::from(DerivationPath::new_bip44_mainnet(account, change, index))
    }

    /// Create a BIP44 testnet derivation path
    #[wasm_bindgen(js_name = "derivationPathBip44Testnet")]
    pub fn derivation_path_bip44_testnet(
        account: u32,
        change: u32,
        index: u32,
    ) -> DerivationPathWasm {
        DerivationPathWasm::from(DerivationPath::new_bip44_testnet(account, change, index))
    }

    /// Create a DIP9 mainnet derivation path
    #[wasm_bindgen(js_name = "derivationPathDip9Mainnet")]
    pub fn derivation_path_dip9_mainnet(
        #[wasm_bindgen(js_name = "featureType")] feature_type: u32,
        account: u32,
        index: u32,
    ) -> DerivationPathWasm {
        DerivationPathWasm::from(DerivationPath::new_dip9_mainnet(
            feature_type,
            account,
            index,
        ))
    }

    /// Create a DIP9 testnet derivation path
    #[wasm_bindgen(js_name = "derivationPathDip9Testnet")]
    pub fn derivation_path_dip9_testnet(
        #[wasm_bindgen(js_name = "featureType")] feature_type: u32,
        account: u32,
        index: u32,
    ) -> DerivationPathWasm {
        DerivationPathWasm::from(DerivationPath::new_dip9_testnet(
            feature_type,
            account,
            index,
        ))
    }

    /// Create a DIP13 mainnet derivation path (for HD masternode keys)
    #[wasm_bindgen(js_name = "derivationPathDip13Mainnet")]
    pub fn derivation_path_dip13_mainnet(account: u32) -> Dip13DerivationPathWasm {
        // DIP13 uses m/9'/5'/account' format (DIP13 uses purpose 9, not 13)
        let path_str = format!("m/{}'/{}'/{}'", DIP13_PURPOSE, DASH_COIN_TYPE, account);

        Dip13DerivationPathWasm {
            path: path_str,
            purpose: DIP13_PURPOSE,
            coin_type: DASH_COIN_TYPE,
            account,
            description: "DIP13 HD identity key path".to_string(),
        }
    }

    /// Create a DIP13 testnet derivation path (for HD masternode keys)
    #[wasm_bindgen(js_name = "derivationPathDip13Testnet")]
    pub fn derivation_path_dip13_testnet(account: u32) -> Dip13DerivationPathWasm {
        // DIP13 uses m/9'/1'/account' format for testnet
        let path_str = format!("m/{}'/{}'/{}'", DIP13_PURPOSE, TESTNET_COIN_TYPE, account);

        Dip13DerivationPathWasm {
            path: path_str,
            purpose: DIP13_PURPOSE,
            coin_type: TESTNET_COIN_TYPE,
            account,
            description: "DIP13 HD identity key path (testnet)".to_string(),
        }
    }

    /// Get child public key from extended public key
    #[wasm_bindgen(js_name = "deriveChildPublicKey")]
    pub fn derive_child_public_key(
        xpub: &str,
        index: u32,
        hardened: bool,
    ) -> Result<String, WasmSdkError> {
        if hardened {
            return Err(WasmSdkError::invalid_argument(
                "Cannot derive hardened child from extended public key",
            ));
        }

        // Disallow indices in the hardened range for non-hardened derivation
        if index >= 0x8000_0000 {
            return Err(WasmSdkError::invalid_argument(
                "Index is in hardened range; use a value < 2^31",
            ));
        }

        // Parse the extended public key
        let parent_xpub = BIP32ExtendedPubKey::from_str(xpub).map_err(|e| {
            WasmSdkError::invalid_argument(format!("Invalid extended public key: {}", e))
        })?;

        // Build a one-step derivation path and derive
        let child_number: ChildNumber = ChildNumber::from(index);
        let path = BIP32DerivationPath::from(vec![child_number]);
        let child_xpub = parent_xpub
            .derive_pub(&path)
            .map_err(|e| WasmSdkError::generic(format!("Failed to derive child key: {}", e)))?;

        Ok(child_xpub.to_string())
    }

    /// Convert extended private key to extended public key
    #[wasm_bindgen(js_name = "xprvToXpub")]
    pub fn xprv_to_xpub(xprv: &str) -> Result<String, WasmSdkError> {
        // Parse the extended private key and convert to extended public key
        let ext_prv = BIP32ExtendedPrivKey::from_str(xprv).map_err(|e| {
            WasmSdkError::invalid_argument(format!("Invalid extended private key: {}", e))
        })?;
        let ext_pub = BIP32ExtendedPubKey::from_priv(&ext_prv);
        Ok(ext_pub.to_string())
    }
}
