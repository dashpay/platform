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
use bip39::Mnemonic;
use dash_sdk::dpp::dashcore::Network;
use dash_sdk::dpp::identity::{IdentityPublicKey, KeyType};
use dash_sdk::platform::identity_keys::{
    check_identity_create_keys_now, derive_identity_key, derive_identity_private_keys,
    derive_new_identity_keys, find_identities_from_seed,
};
use js_sys::Array;
use wasm_bindgen::prelude::*;
use wasm_dpp2::enums::keys::key_type::KeyTypeWasm;
use wasm_dpp2::utils::{
    try_from_options_optional_with, try_from_options_with, try_to_array, try_to_bytes,
    try_to_string, try_to_u32,
};
use wasm_dpp2::{IdentityPublicKeyWasm, IdentitySignerWasm, IdentityWasm, NetworkWasm};
use zeroize::Zeroizing;

#[wasm_bindgen(typescript_custom_section)]
const IDENTITY_KEYS_TS: &'static str = r#"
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

/**
 * Options for deriving one identity key of a post-quantum type from a wallet's seed.
 */
export type DeriveIdentityKeyOptions = WalletSeedSource & {
  /** The network the key is for: mainnet derives at coin type 5, every other network at 1. */
  network: NetworkLike;
  /**
   * The key's type: a post-quantum type the Dash hardened tree derives, such as `ML_DSA_65`
   * (which types it derives is the SDK's rule). Others are refused.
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

/// The 64 byte BIP39 seed of the options' `seed`, or of their `mnemonic` and `passphrase`.
/// Exactly one of `seed` and `mnemonic` must be given. Every copy made here is wiped on drop.
fn seed_from_options(options: &JsValue) -> Result<Zeroizing<[u8; 64]>, WasmSdkError> {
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
        (None, Some(mnemonic)) => {
            let mnemonic = Mnemonic::parse_normalized(&mnemonic).map_err(|e| {
                WasmSdkError::invalid_argument(format!("Invalid mnemonic phrase: {e}"))
            })?;
            Ok(Zeroizing::new(mnemonic.to_seed(
                passphrase.as_deref().map(String::as_str).unwrap_or(""),
            )))
        }
        (Some(_), Some(_)) => Err(WasmSdkError::invalid_argument(
            "give either a seed or a mnemonic, not both",
        )),
        (None, None) => Err(WasmSdkError::invalid_argument(
            "a seed or a mnemonic is required",
        )),
    }
}

fn network_from_options(options: &JsValue) -> Result<Network, WasmSdkError> {
    Ok(try_from_options_with(options, "network", |value| NetworkWasm::try_from(value))?.into())
}

fn u32_from_options(options: &JsValue, name: &str) -> Result<u32, WasmSdkError> {
    Ok(try_from_options_with(options, name, |value| {
        try_to_u32(value, name)
    })?)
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
    /// The private key, in the form the SDK signs with: the 32 byte seed of the key pair. A
    /// copy: the object wipes its own when it is freed (`free()`), the copy is the caller's to
    /// clear.
    #[wasm_bindgen(getter = "privateKey")]
    pub fn private_key(&self) -> Vec<u8> {
        self.private_key.to_vec()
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
#[wasm_bindgen(js_name = "NewIdentityKeys")]
pub struct NewIdentityKeysWasm {
    public_keys: Vec<IdentityPublicKey>,
    signer: IdentitySignerWasm,
}

#[wasm_bindgen(js_class = NewIdentityKeys)]
impl NewIdentityKeysWasm {
    /// The keys, by key id: AUTHENTICATION MASTER (0), AUTHENTICATION HIGH (1), AUTHENTICATION
    /// CRITICAL (2) and TRANSFER CRITICAL (3), all `ML_DSA_65`. Add them to the identity.
    #[wasm_bindgen(getter = "publicKeys")]
    pub fn public_keys(&self) -> Vec<IdentityPublicKeyWasm> {
        self.public_keys
            .iter()
            .cloned()
            .map(IdentityPublicKeyWasm::from)
            .collect()
    }

    /// A signer holding the keys' private keys, for the identity create (which proves
    /// possession of each key) and the identity's later transitions.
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
    /// Derives from a wallet's BIP39 seed (or mnemonic) the identity key of a post-quantum
    /// type at an identity index and key index, in the Dash hardened tree every wallet derives
    /// these keys in: its private key, its public key data and its path. Key types the tree does
    /// not derive (the secp256k1 family, BLS, ML-KEM, P-384) are refused.
    #[wasm_bindgen(js_name = "deriveIdentityKey")]
    pub fn derive_identity_key(
        options: DeriveIdentityKeyOptionsJs,
    ) -> Result<DerivedIdentityKeyWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let seed = seed_from_options(&options)?;
        let key_type: KeyType =
            try_from_options_with(&options, "keyType", |value| KeyTypeWasm::try_from(value))?
                .into();
        let derived = derive_identity_key(
            &seed,
            network_from_options(&options)?,
            key_type,
            u32_from_options(&options, "identityIndex")?,
            u32_from_options(&options, "keyIndex")?,
        )?;
        Ok(DerivedIdentityKeyWasm {
            private_key: derived.private_key,
            public_key_data: derived.public_key_data,
            path: derived.path,
        })
    }

    /// Derives the keys the identity at an identity index of a wallet registers when it is
    /// created, and a signer holding their private keys: four `ML_DSA_65` keys, AUTHENTICATION
    /// MASTER (key id 0), AUTHENTICATION HIGH (1), AUTHENTICATION CRITICAL (2) and TRANSFER
    /// CRITICAL (3), each derived at its key id. The private keys never leave the signer.
    ///
    /// Check the keys at the network's protocol version (`checkIdentityCreateKeys`) before
    /// funding the identity: a network before protocol version 16 refuses `ML_DSA_65` keys.
    #[wasm_bindgen(js_name = "newIdentityKeys")]
    pub fn new_identity_keys(
        options: NewIdentityKeysOptionsJs,
    ) -> Result<NewIdentityKeysWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let seed = seed_from_options(&options)?;
        let keys = derive_new_identity_keys(
            &seed,
            network_from_options(&options)?,
            u32_from_options(&options, "identityIndex")?,
        )?;
        let mut signer = IdentitySignerWasm::default();
        let mut public_keys = Vec::with_capacity(keys.len());
        for key in keys {
            signer.add_identity_key_with_private_key(&key.public_key, key.private_key)?;
            public_keys.push(key.public_key);
        }
        Ok(NewIdentityKeysWasm {
            public_keys,
            signer,
        })
    }

    /// A signer for the keys of the identity at an identity index of a wallet that the wallet's
    /// seed reproduces: each key whose type the Dash hardened tree derives and whose data is
    /// that of the key of its type derived at its key id. Keys added from elsewhere, keys of
    /// other types and disabled keys are left out; `signer.keyCount` says how many it holds.
    /// For an identity found with `findIdentitiesFromSeed`.
    #[wasm_bindgen(js_name = "identitySignerFromSeed")]
    pub fn identity_signer_from_seed(
        options: IdentitySignerFromSeedOptionsJs,
    ) -> Result<IdentitySignerWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let seed = seed_from_options(&options)?;
        let public_keys = try_from_options_with(&options, "publicKeys", |value| Ok(value.clone()))?;
        let public_keys = public_keys_from_js(&public_keys, "publicKeys")?;
        let keys = derive_identity_private_keys(
            &seed,
            network_from_options(&options)?,
            u32_from_options(&options, "identityIndex")?,
            &public_keys,
        )?;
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
    #[wasm_bindgen(js_name = "checkIdentityCreateKeys")]
    pub async fn check_identity_create_keys(
        &self,
        #[wasm_bindgen(js_name = "publicKeys")] public_keys: IdentityPublicKeyArrayJs,
    ) -> Result<(), WasmSdkError> {
        let public_keys = public_keys_from_js(&public_keys.into(), "publicKeys")?;
        Ok(check_identity_create_keys_now(self.inner_sdk(), &public_keys).await?)
    }

    /// Finds the identities a wallet's seed registered with `newIdentityKeys`, on the SDK's
    /// network: for each identity index from `startIndex` on, it looks up the identity holding
    /// the `ML_DSA_65` MASTER key derived there (key id 0), a proved query by the key's unique
    /// hash, and stops after `gapLimit` indices in a row hold none. Resolves to the identities
    /// found, in index order, each with its index; `identitySignerFromSeed` gives a signer for
    /// its keys.
    #[wasm_bindgen(
        js_name = "findIdentitiesFromSeed",
        unchecked_return_type = "Array<FoundIdentity>"
    )]
    pub async fn find_identities_from_seed(
        &self,
        options: FindIdentitiesFromSeedOptionsJs,
    ) -> Result<Array, WasmSdkError> {
        let options: JsValue = options.into();
        let seed = seed_from_options(&options)?;
        let start_index = try_from_options_optional_with(&options, "startIndex", |v| {
            try_to_u32(v, "startIndex")
        })?
        .unwrap_or(0);
        let gap_limit =
            try_from_options_optional_with(&options, "gapLimit", |v| try_to_u32(v, "gapLimit"))?;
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
    use dash_sdk::dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dash_sdk::dpp::identity::signer::Signer;
    use dash_sdk::dpp::util::ml_dsa_65;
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
            assert_eq!(hex::encode(derived.private_key()), PINNED_PRIVATE_KEY);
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

    /// The four keys of a new identity, and a signer that signs for each in its own scheme: the
    /// derivation and the signature run on wasm32, as an app runs them.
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
        assert_eq!(public_keys.len(), 4);
        assert_eq!(signer.key_count(), 4);
        for (key_id, key) in (0u32..).zip(&public_keys) {
            assert_eq!(key.id(), key_id);
            assert_eq!(key.key_type(), KeyType::ML_DSA_65);
            let signature = ready(signer.sign(key, b"signable bytes")).expect("signs");
            ml_dsa_65::verify_data_signature(
                b"signable bytes",
                signature.as_slice(),
                key.data().as_slice(),
            )
            .expect("the signature verifies");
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
        for (identity_index, held) in [(3, 4), (4, 0)] {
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
