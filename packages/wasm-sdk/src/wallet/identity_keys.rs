//! Bindings for the identity keys a wallet makes from its BIP39 seed: a post-quantum identity key
//! of a type at a slot, the keys a new identity registers with a signer for them, a signer for
//! the keys of an identity the seed reproduces, the identities a seed registered, and the check
//! of a registration's keys at the network's protocol version.
//!
//! The SDK decides every one of these (`dash_sdk::platform::identity_keys`, which derives with
//! dpp's `identity::hardened_derivation`, the rule the Rust wallet follows too), so one mnemonic
//! gives the same keys in every client. These functions only convert their arguments, results
//! and errors.

use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::wallet::seed_source::{network_from_options, seed_from_options, u32_from_options};
use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dash_sdk::dpp::identity::{IdentityPublicKey, KeyType};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::identity_keys::{
    check_identity_create_keys_now, derive_identity_key, derive_identity_signing_keys,
    derive_new_identity_keys, find_identities_from_seed,
};
use js_sys::{Array, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_dpp2::enums::keys::key_type::KeyTypeWasm;
use wasm_dpp2::utils::{
    try_from_options_optional_with, try_from_options_with, try_to_array, try_to_u32,
};
use wasm_dpp2::{IdentityPublicKeyWasm, IdentitySignerWasm, IdentityWasm};
use zeroize::Zeroizing;

#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_KEYS_TS: &'static str = r#"
/**
 * Options for deriving one identity key of a post-quantum type from a wallet's seed.
 */
export type DeriveIdentityKeyOptions = WalletSeedSource & {
  /** The network the key is for: mainnet derives at coin type 5, every other network at 1. */
  network: NetworkLike;
  /**
   * The key's type: one the SDK derives from the seed alone, such as `ML_DSA_65` (which types,
   * and in which tree, is the SDK's rule). The secp256k1 family, BLS and the script hash are
   * refused.
   */
  keyType: KeyTypeLike;
  /** The identity's index in the wallet, an integer below 2^31. */
  identityIndex: number;
  /** The key's index in the identity, an integer below 2^31. */
  keyIndex: number;
};

/**
 * Options for deriving the keys a new identity registers.
 */
export type NewIdentityKeysOptions = WalletSeedSource & {
  /** The network the identity is for. */
  network: NetworkLike;
  /** The identity's index in the wallet, an integer below 2^31. */
  identityIndex: number;
  /**
   * The protocol version the identity is created at. It decides only whether the two key
   * exchange keys follow the four (where the version has the key exchange contract, 16 on): the
   * four are post-quantum keys at every version, which a network before protocol version 16
   * refuses. There is no classical set for such a network here, unlike the Rust wallet. Defaults
   * to the latest version this SDK knows; a version it does not know is refused.
   */
  protocolVersion?: number;
};

/**
 * Options for a signer of the keys of an identity a wallet registered.
 */
export type IdentitySignerFromSeedOptions = WalletSeedSource & {
  /** The network the identity is on. */
  network: NetworkLike;
  /** The identity's index in the wallet (see `FoundIdentity.identityIndex`). */
  identityIndex: number;
  /** The identity's keys, as `Identity.publicKeys` gives them. */
  publicKeys: IdentityPublicKey[];
};

/**
 * Options for finding the identities a wallet's seed registered.
 */
export type FindIdentitiesFromSeedOptions = WalletSeedSource & {
  /** The identity index to start at. Defaults to 0. */
  startIndex?: number;
  /** How many identity indices in a row may hold no identity before the search stops. Defaults to 5. */
  gapLimit?: number;
};
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DeriveIdentityKeyOptions")]
    pub type DeriveIdentityKeyOptionsJs;

    #[wasm_bindgen(typescript_type = "NewIdentityKeysOptions")]
    pub type NewIdentityKeysOptionsJs;

    #[wasm_bindgen(typescript_type = "IdentitySignerFromSeedOptions")]
    pub type IdentitySignerFromSeedOptionsJs;

    #[wasm_bindgen(typescript_type = "FindIdentitiesFromSeedOptions")]
    pub type FindIdentitiesFromSeedOptionsJs;

    #[wasm_bindgen(typescript_type = "IdentityPublicKey[]")]
    pub type IdentityPublicKeyArrayJs;
}

fn public_keys_from_js(
    value: &JsValue,
    name: &str,
) -> Result<Vec<IdentityPublicKey>, WasmSdkError> {
    try_to_array(value, name)?
        .iter()
        .enumerate()
        .map(|(index, key)| {
            IdentityPublicKeyWasm::try_from(&key)
                .map(IdentityPublicKey::from)
                .map_err(|e| {
                    WasmSdkError::invalid_argument(format!(
                        "{name}[{index}] is not an IdentityPublicKey: {e}"
                    ))
                })
        })
        .collect()
}

/// An identity key derived from a wallet's seed: its private key, its public key data and its
/// derivation path.
#[wasm_bindgen(js_name = "DerivedIdentityKey")]
pub struct DerivedIdentityKeyWasm {
    private_key: Zeroizing<Vec<u8>>,
    public_key_data: Vec<u8>,
    path: String,
}

#[wasm_bindgen(js_class = DerivedIdentityKey)]
impl DerivedIdentityKeyWasm {
    /// The private key, in the form the SDK keeps it: 32 bytes for `ML_DSA_65` and `ML_DSA_44`
    /// (the seed of the key pair), 80 for `ML_DSA_65_ECDSA_P384` (the ML-DSA seed, then the
    /// P-384 scalar), 112 for `ML_KEM_768_ECDH_P384` (the ML-KEM seed, then the P-384 scalar),
    /// 48 for `ECDSA_P384` (the P-384 scalar). A
    /// copy made straight into JavaScript memory, so no unwiped copy is left in the module's:
    /// the object wipes its own when it is freed (`free()`), the copy is the caller's to clear.
    #[wasm_bindgen(getter = "privateKey")]
    pub fn private_key(&self) -> Uint8Array {
        Uint8Array::from(self.private_key.as_slice())
    }

    /// The data an identity holds for the key: the public key.
    #[wasm_bindgen(getter = "publicKeyData")]
    pub fn public_key_data(&self) -> Vec<u8> {
        self.public_key_data.clone()
    }

    /// The derivation path, `m/9'/coin_type'/5'/0'/key_type'/identity_index'/key_index'`.
    #[wasm_bindgen(getter = "path")]
    pub fn path(&self) -> String {
        self.path.clone()
    }
}

/// The keys a new identity registers and a signer holding their private keys.
///
/// The object holds the private keys until it is freed (`free()`): reading `signer` gives a
/// copy of the signer, which holds its own. An app that must wipe the keys at a given moment
/// (a wallet locking) keeps this object and frees it and every signer read from it then.
#[wasm_bindgen(js_name = "NewIdentityKeys")]
pub struct NewIdentityKeysWasm {
    public_keys: Vec<IdentityPublicKey>,
    signer: IdentitySignerWasm,
}

#[wasm_bindgen(js_class = NewIdentityKeys)]
impl NewIdentityKeysWasm {
    /// The keys, by key id: AUTHENTICATION MASTER (0, `ML_DSA_65_ECDSA_P384`), AUTHENTICATION
    /// HIGH (1, `ML_DSA_44`), AUTHENTICATION CRITICAL (2, `ML_DSA_65`) and TRANSFER CRITICAL (3,
    /// `ML_DSA_65`), then, where the protocol version has the key exchange contract, the key
    /// key exchanges are written to (4, `ML_KEM_768_ECDH_P384` DECRYPTION MEDIUM) and the key
    /// that signs them (5, `ECDSA_P384` AUTHENTICATION MEDIUM), both bound to the key
    /// exchange contract's `keyExchange` type. Add them to the identity.
    #[wasm_bindgen(getter = "publicKeys")]
    pub fn public_keys(&self) -> Vec<IdentityPublicKeyWasm> {
        self.public_keys
            .iter()
            .cloned()
            .map(IdentityPublicKeyWasm::from)
            .collect()
    }

    /// A signer holding the private keys of the keys that sign, for the identity create (which
    /// proves possession of each) and the identity's later transitions: every key but the key
    /// exchange recipient key, which signs nothing (`deriveIdentityKey` derives it again when it
    /// is needed). A copy: free it, and this object, to wipe the keys.
    #[wasm_bindgen(getter = "signer")]
    pub fn signer(&self) -> IdentitySignerWasm {
        self.signer.clone()
    }
}

/// An identity a wallet's seed registered.
#[wasm_bindgen(js_name = "FoundIdentity")]
pub struct FoundIdentityWasm {
    identity_index: u32,
    identity: IdentityWasm,
}

#[wasm_bindgen(js_class = FoundIdentity)]
impl FoundIdentityWasm {
    /// The identity's index in the wallet, which its keys are derived at.
    #[wasm_bindgen(getter = "identityIndex")]
    pub fn identity_index(&self) -> u32 {
        self.identity_index
    }

    /// The identity.
    #[wasm_bindgen(getter = "identity")]
    pub fn identity(&self) -> IdentityWasm {
        self.identity.clone()
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Derives from a wallet's BIP39 seed (or mnemonic) the identity key of a type at an
    /// identity index and key index, in the tree every wallet derives keys of that type in (the
    /// Dash hardened tree, or the P-384 tree for `ECDSA_P384`): its private key, its public key
    /// data and its path. Key types derived from no seed alone (the secp256k1 family, BLS, the
    /// script hash) are refused.
    #[wasm_bindgen(js_name = "deriveIdentityKey")]
    pub fn derive_identity_key(
        options: DeriveIdentityKeyOptionsJs,
    ) -> Result<DerivedIdentityKeyWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let key_type: KeyType =
            try_from_options_with(&options, "keyType", |value| KeyTypeWasm::try_from(value))?
                .into();
        let network = network_from_options(&options)?;
        let identity_index = u32_from_options(&options, "identityIndex")?;
        let key_index = u32_from_options(&options, "keyIndex")?;
        // The secret last, so no other read runs while it is held.
        let seed = seed_from_options(&options)?;
        let derived = derive_identity_key(&seed, network, key_type, identity_index, key_index)?;
        Ok(DerivedIdentityKeyWasm {
            private_key: derived.private_key,
            public_key_data: derived.public_key_data,
            path: derived.path,
        })
    }

    /// Derives the keys the identity at an identity index of a wallet registers when it is
    /// created at a protocol version (`protocolVersion`, the latest this SDK knows by default),
    /// and a signer holding the private keys of those that sign: the SDK's set
    /// (`derive_new_identity_keys`, the set the Rust wallet registers from protocol version 16;
    /// before it the Rust wallet registers classical keys, which this does not). AUTHENTICATION
    /// MASTER (key id 0, `ML_DSA_65_ECDSA_P384`), AUTHENTICATION HIGH (1, `ML_DSA_44`),
    /// AUTHENTICATION CRITICAL (2, `ML_DSA_65`) and TRANSFER CRITICAL (3, `ML_DSA_65`), then,
    /// where the version has the key exchange contract, the two key exchange keys at 4 and 5,
    /// each derived at its key id. The private keys never leave the signer.
    ///
    /// Check the keys at the network's protocol version (`checkIdentityCreateKeys`) before
    /// funding the identity: a network before protocol version 16 refuses post-quantum keys.
    #[wasm_bindgen(js_name = "newIdentityKeys")]
    pub fn new_identity_keys(
        options: NewIdentityKeysOptionsJs,
    ) -> Result<NewIdentityKeysWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let network = network_from_options(&options)?;
        let identity_index = u32_from_options(&options, "identityIndex")?;
        let platform_version =
            match try_from_options_optional_with(&options, "protocolVersion", |value| {
                try_to_u32(value, "protocolVersion")
            })? {
                Some(protocol_version) => PlatformVersion::get(protocol_version).map_err(|_| {
                    WasmSdkError::invalid_argument(format!(
                    "protocolVersion {protocol_version} is not one this SDK knows (it knows up \
                     to {})",
                    PlatformVersion::latest().protocol_version
                ))
                })?,
                None => PlatformVersion::latest(),
            };
        // The secret last, so no other read runs while it is held.
        let seed = seed_from_options(&options)?;
        let keys = derive_new_identity_keys(&seed, network, identity_index, platform_version)?;
        let mut signer = IdentitySignerWasm::default();
        let mut public_keys = Vec::with_capacity(keys.len());
        for key in keys {
            // The key exchange recipient key signs nothing, and the create asks for no proof
            // of possession of it
            if key.public_key.key_type().signs_with_private_key() {
                signer.add_identity_key_with_private_key(&key.public_key, key.private_key)?;
            }
            public_keys.push(key.public_key);
        }
        Ok(NewIdentityKeysWasm {
            public_keys,
            signer,
        })
    }

    /// A signer for the keys of the identity at an identity index of a wallet that the wallet's
    /// seed reproduces and that sign: each enabled key of a type a private key signs for, whose
    /// data is that of the key of its type derived at its key id. Keys added from elsewhere,
    /// encryption keys, keys of other types and disabled keys are left out; `signer.keyCount`
    /// says how many it holds.
    /// For an identity found with `findIdentitiesFromSeed`.
    #[wasm_bindgen(js_name = "identitySignerFromSeed")]
    pub fn identity_signer_from_seed(
        options: IdentitySignerFromSeedOptionsJs,
    ) -> Result<IdentitySignerWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let public_keys = try_from_options_with(&options, "publicKeys", |value| Ok(value.clone()))?;
        let public_keys = public_keys_from_js(&public_keys, "publicKeys")?;
        let network = network_from_options(&options)?;
        let identity_index = u32_from_options(&options, "identityIndex")?;
        // The secret last, so no other read runs while it is held.
        let seed = seed_from_options(&options)?;
        let keys = derive_identity_signing_keys(&seed, network, identity_index, &public_keys)?;
        let mut signer = IdentitySignerWasm::default();
        for key in keys {
            signer.add_identity_key_with_private_key(&key.public_key, key.private_key)?;
        }
        Ok(signer)
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Checks the keys of an identity create as Platform checks them at the protocol version
    /// the network runs now (one proved query): a key of a type the network does not know yet,
    /// a classical key a new identity may no longer register (from protocol version 16) and a
    /// key set Platform's key structure check refuses are refused here, before anything is
    /// funded or sent. Refused too when the network's version cannot be proved.
    ///
    /// `identityCreate` and `identityCreateFromAddresses` run this check before they broadcast;
    /// call it before funding an asset lock, which `identityCreate` cannot undo.
    ///
    /// It reads the keys alone: it does not tell whether a key is registered already, which
    /// Platform refuses too, so use an identity index the wallet has not registered before. A
    /// refusal carries the code of the consensus error Platform would give; an SDK older than
    /// the network refuses with a `Config` error.
    #[wasm_bindgen(js_name = "checkIdentityCreateKeys")]
    pub async fn check_identity_create_keys(
        &self,
        #[wasm_bindgen(js_name = "publicKeys")] public_keys: IdentityPublicKeyArrayJs,
    ) -> Result<(), WasmSdkError> {
        let public_keys = public_keys_from_js(&public_keys.into(), "publicKeys")?;
        Ok(check_identity_create_keys_now(self.inner_sdk(), &public_keys).await?)
    }

    /// Finds the identities a wallet's seed registered, on the SDK's network: for each identity
    /// index from `startIndex` on, it looks up the identity holding the MASTER key derived
    /// there (key id 0), a proved query by the key's unique hash, and stops after `gapLimit`
    /// indices in a row hold none. The index is looked up by the `ML_DSA_65_ECDSA_P384` key
    /// `newIdentityKeys` registers, by the secp256k1 key of a wallet's BIP32 identity path
    /// (every identity a wallet registered before protocol version 16 carries it), and by a
    /// MASTER key of each other type the seed derives and Platform takes a new MASTER key of
    /// (`SLH_DSA_SHA2_128S`). Where none of these finds an identity, it is looked up by the hash of
    /// the secp256k1 key (`ECDSA_HASH160`), which older versions of Dash Evo Tool registered, and
    /// by a hashed composite key (`ML_DSA_65_ECDSA_P384_HASH256`).
    /// Anyone can register an identity naming a hash, so one found by it is returned only when the
    /// seed gives every key that can sign for it; its index counts as used either way. No more than
    /// 101 identities holding one hash are read: one beyond them is not returned, and nothing in
    /// the result says so. Resolves to the identities found, in index order, each with its index.
    /// Identities registered at the same index with MASTER keys of different types are returned
    /// under that index, except one found only by a hash, which is not looked for where another was
    /// found.
    ///
    /// Finding an identity is not having its keys: `identitySignerFromSeed` signs with the keys
    /// of the seed's own trees, and holds none for an identity registered with the BIP32
    /// secp256k1 keys. Such an identity is returned so that its index is known to be used.
    ///
    /// Each index costs a key pair and a proved query for each of those key types, the
    /// queries sent together, for every index from `startIndex` to the end of the first run of
    /// `gapLimit` empty indices, and an index where these find nothing one query more for each
    /// of the two hashes, and one for each identity that holds one. The nodes answering learn the
    /// hash of each MASTER key asked for, the empty indices included, so they can link the
    /// identities found in one search.
    #[wasm_bindgen(
        js_name = "findIdentitiesFromSeed",
        unchecked_return_type = "Array<FoundIdentity>"
    )]
    pub async fn find_identities_from_seed(
        &self,
        options: FindIdentitiesFromSeedOptionsJs,
    ) -> Result<Array, WasmSdkError> {
        let options: JsValue = options.into();
        let start_index = try_from_options_optional_with(&options, "startIndex", |v| {
            try_to_u32(v, "startIndex")
        })?
        .unwrap_or(0);
        let gap_limit =
            try_from_options_optional_with(&options, "gapLimit", |v| try_to_u32(v, "gapLimit"))?;
        // The secret last, so no other read runs while it is held.
        let seed = seed_from_options(&options)?;
        let found = find_identities_from_seed(self.inner_sdk(), &seed, start_index, gap_limit)
            .await
            .map_err(|e| WasmSdkError::with_context("Failed to find the wallet's identities", e))?;
        let array = Array::new();
        for found in found {
            array.push(&JsValue::from(FoundIdentityWasm {
                identity_index: found.identity_index,
                identity: found.identity.into(),
            }));
        }
        Ok(array)
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod binding_tests {
    use super::*;
    use bip39::Mnemonic;
    use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dash_sdk::dpp::identity::signer::Signer;
    use dash_sdk::dpp::util::{ecdsa_p384, ml_dsa_44, ml_dsa_65, ml_dsa_65_ecdsa_p384};
    use js_sys::{Object, Reflect, Uint8Array};
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_test::wasm_bindgen_test;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon about";

    /// The key key-wallet, dpp, the Rust wallet and legacy wasm-dpp pin: testnet ML_DSA_65 at
    /// identity 1, key 2.
    const PINNED_PRIVATE_KEY: &str =
        "47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf";

    fn object(fields: &[(&str, JsValue)]) -> JsValue {
        let object = Object::new();
        for (key, value) in fields {
            Reflect::set(&object, &JsValue::from_str(key), value).expect("fixture property");
        }
        object.into()
    }

    fn seed() -> JsValue {
        let seed = Mnemonic::parse_normalized(MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("");
        Uint8Array::from(seed.as_slice()).into()
    }

    fn derive_options(source: (&str, JsValue), key_type: &str) -> DeriveIdentityKeyOptionsJs {
        object(&[
            source,
            ("network", "testnet".into()),
            ("keyType", key_type.into()),
            ("identityIndex", 1.into()),
            ("keyIndex", 2.into()),
        ])
        .unchecked_into()
    }

    /// Runs a signer future, which never waits.
    fn ready<T>(future: impl Future<Output = T>) -> T {
        let mut future = std::pin::pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the signer does not wait"),
        }
    }

    #[wasm_bindgen_test]
    fn should_derive_the_pinned_key_from_the_seed_and_from_the_mnemonic() {
        for source in [("seed", seed()), ("mnemonic", MNEMONIC.into())] {
            let derived =
                WasmSdk::derive_identity_key(derive_options(source, "ml_dsa_65")).expect("derives");
            assert_eq!(
                hex::encode(derived.private_key().to_vec()),
                PINNED_PRIVATE_KEY
            );
            assert_eq!(derived.path(), "m/9'/1'/5'/0'/5'/1'/2'");
            assert_eq!(derived.public_key_data().len(), ml_dsa_65::PUBLIC_KEY_SIZE);
        }
    }

    #[wasm_bindgen_test]
    fn should_refuse_a_secret_given_twice_or_not_at_all_and_a_seed_of_another_size() {
        let both: DeriveIdentityKeyOptionsJs = object(&[
            ("seed", seed()),
            ("mnemonic", MNEMONIC.into()),
            ("network", "testnet".into()),
            ("keyType", "ml_dsa_65".into()),
            ("identityIndex", 0.into()),
            ("keyIndex", 0.into()),
        ])
        .unchecked_into();
        assert!(WasmSdk::derive_identity_key(both).is_err());

        let neither: DeriveIdentityKeyOptionsJs = object(&[
            ("network", "testnet".into()),
            ("keyType", "ml_dsa_65".into()),
            ("identityIndex", 0.into()),
            ("keyIndex", 0.into()),
        ])
        .unchecked_into();
        assert!(WasmSdk::derive_identity_key(neither).is_err());

        let short = Uint8Array::from([7u8; 63].as_slice()).into();
        assert!(
            WasmSdk::derive_identity_key(derive_options(("seed", short), "ml_dsa_65")).is_err()
        );

        let seed_with_passphrase: DeriveIdentityKeyOptionsJs = object(&[
            ("seed", seed()),
            ("passphrase", "TREZOR".into()),
            ("network", "testnet".into()),
            ("keyType", "ml_dsa_65".into()),
            ("identityIndex", 0.into()),
            ("keyIndex", 0.into()),
        ])
        .unchecked_into();
        assert!(WasmSdk::derive_identity_key(seed_with_passphrase).is_err());
    }

    #[wasm_bindgen_test]
    fn should_refuse_a_key_type_the_hardened_tree_does_not_derive() {
        assert!(
            WasmSdk::derive_identity_key(derive_options(("seed", seed()), "ecdsa_secp256k1"))
                .is_err()
        );
    }

    /// The six keys of a new identity at the latest protocol version, and a signer that signs
    /// for each signing key in its own scheme (key 4, the DECRYPTION key for key exchanges,
    /// signs nothing): the derivation and the signature run on wasm32, as an app runs them.
    #[wasm_bindgen_test]
    fn should_derive_new_identity_keys_and_sign_for_each() {
        let options: NewIdentityKeysOptionsJs = object(&[
            ("seed", seed()),
            ("network", "testnet".into()),
            ("identityIndex", 0.into()),
        ])
        .unchecked_into();
        let keys = WasmSdk::new_identity_keys(options).expect("derives");
        let public_keys: Vec<IdentityPublicKey> = keys
            .public_keys()
            .into_iter()
            .map(IdentityPublicKey::from)
            .collect();
        let signer = keys.signer();
        assert_eq!(
            public_keys
                .iter()
                .map(|key| (key.id(), key.key_type()))
                .collect::<Vec<_>>(),
            vec![
                (0, KeyType::ML_DSA_65_ECDSA_P384),
                (1, KeyType::ML_DSA_44),
                (2, KeyType::ML_DSA_65),
                (3, KeyType::ML_DSA_65),
                (4, KeyType::ML_KEM_768_ECDH_P384),
                (5, KeyType::ECDSA_P384),
            ]
        );
        assert_eq!(signer.key_count(), 5);
        for key in public_keys
            .iter()
            .filter(|key| key.key_type() != KeyType::ML_KEM_768_ECDH_P384)
        {
            let data = b"signable bytes";
            let signature = ready(signer.sign(key, data)).expect("signs");
            let (signature, public_key) = (signature.as_slice(), key.data().as_slice());
            let verified = match key.key_type() {
                KeyType::ML_DSA_65_ECDSA_P384 => {
                    ml_dsa_65_ecdsa_p384::verify_data_signature(data, signature, public_key).is_ok()
                }
                KeyType::ML_DSA_44 => {
                    ml_dsa_44::verify_data_signature(data, signature, public_key).is_ok()
                }
                KeyType::ML_DSA_65 => {
                    ml_dsa_65::verify_data_signature(data, signature, public_key).is_ok()
                }
                KeyType::ECDSA_P384 => {
                    ecdsa_p384::verify_data_signature(data, signature, public_key).is_ok()
                }
                other => panic!("key {} of type {other:?} signs", key.id()),
            };
            assert!(verified, "key {}'s signature verifies", key.id());
        }
    }

    /// A signer from the seed holds the keys the seed registered at the identity's index, and
    /// none at another index.
    #[wasm_bindgen_test]
    fn should_hold_the_keys_the_seed_reproduces_at_the_identity_index() {
        let keys = WasmSdk::new_identity_keys(
            object(&[
                ("mnemonic", MNEMONIC.into()),
                ("network", "testnet".into()),
                ("identityIndex", 3.into()),
            ])
            .unchecked_into(),
        )
        .expect("derives");
        let public_keys: js_sys::Array =
            keys.public_keys().into_iter().map(JsValue::from).collect();
        // The five signing keys; key 4, the DECRYPTION key for key exchanges, signs nothing.
        for (identity_index, held) in [(3, 5), (4, 0)] {
            let signer = WasmSdk::identity_signer_from_seed(
                object(&[
                    ("seed", seed()),
                    ("network", "testnet".into()),
                    ("identityIndex", identity_index.into()),
                    ("publicKeys", public_keys.clone().into()),
                ])
                .unchecked_into(),
            )
            .expect("derives");
            assert_eq!(signer.key_count(), held, "identity index {identity_index}");
        }
    }
}
