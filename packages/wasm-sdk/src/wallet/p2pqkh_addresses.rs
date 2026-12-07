//! Bindings for a wallet's post-quantum `P2pqkh` platform addresses: the key of an address,
//! derived from the wallet's BIP39 seed, and a run of addresses with a signer for them.
//!
//! The SDK decides the derivation (`dash_sdk::platform::address_keys`, which derives with dpp's
//! `address_funds::hardened_derivation`, the rule the Rust wallet follows too), so one mnemonic
//! owns the same addresses in every client. These functions only convert their arguments,
//! results and errors.

use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::wallet::seed_source::{network_from_options, seed_from_options, u32_from_options};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::identity::KeyType;
use dash_sdk::platform::address_keys::{
    derive_p2pqkh_address_key, derive_p2pqkh_address_keys, DEFAULT_P2PQKH_KEY_TYPE,
};
use wasm_bindgen::prelude::*;
use wasm_dpp2::enums::keys::key_type::KeyTypeWasm;
use wasm_dpp2::utils::{try_from_options_optional_with, try_to_u32};
use wasm_dpp2::{PlatformAddressSignerWasm, PlatformAddressWasm};
use zeroize::Zeroizing;

#[wasm_bindgen(typescript_custom_section)]
const P2PQKH_ADDRESSES_TS: &'static str = r#"
/**
 * Options for deriving the key of one post-quantum (`P2PQKH`) platform address from a wallet's
 * seed, at `m/9'/coin_type'/17'/account'/0'/key_type'/index'`.
 */
export type DeriveP2pqkhAddressKeyOptions = WalletSeedSource & {
  /** The network the address is for: mainnet derives at coin type 5, every other network at 1. */
  network: NetworkLike;
  /** The platform payment account. Defaults to 0. */
  account?: number;
  /** The address key's type. Defaults to `ML_DSA_65`. */
  keyType?: KeyTypeLike;
  /** The address's index, an integer below 2^31. */
  index: number;
};

/**
 * Options for deriving a run of post-quantum (`P2PQKH`) platform addresses and a signer for
 * them.
 */
export type P2pqkhAddressKeysOptions = WalletSeedSource & {
  /** The network the addresses are for. */
  network: NetworkLike;
  /** The platform payment account. Defaults to 0. */
  account?: number;
  /** The address key type. Defaults to `ML_DSA_65`. */
  keyType?: KeyTypeLike;
  /** The first address index. Defaults to 0. */
  startIndex?: number;
  /** How many addresses. */
  count: number;
};
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DeriveP2pqkhAddressKeyOptions")]
    pub type DeriveP2pqkhAddressKeyOptionsJs;

    #[wasm_bindgen(typescript_type = "P2pqkhAddressKeysOptions")]
    pub type P2pqkhAddressKeysOptionsJs;
}

/// The options' `account`, 0 when not given.
fn account_from_options(options: &JsValue) -> Result<u32, WasmSdkError> {
    Ok(
        try_from_options_optional_with(options, "account", |value| try_to_u32(value, "account"))?
            .unwrap_or(0),
    )
}

/// The options' `keyType`, the SDK's default when not given.
fn key_type_from_options(options: &JsValue) -> Result<KeyType, WasmSdkError> {
    Ok(
        try_from_options_optional_with(options, "keyType", |value| KeyTypeWasm::try_from(value))?
            .map(KeyType::from)
            .unwrap_or(DEFAULT_P2PQKH_KEY_TYPE),
    )
}

/// The key of a post-quantum `P2PQKH` platform address, derived from a wallet's seed.
#[wasm_bindgen(js_name = "DerivedP2pqkhAddressKey")]
pub struct DerivedP2pqkhAddressKeyWasm {
    address: PlatformAddress,
    private_key: Zeroizing<Vec<u8>>,
    public_key: Vec<u8>,
    path: String,
}

#[wasm_bindgen(js_class = DerivedP2pqkhAddressKey)]
impl DerivedP2pqkhAddressKeyWasm {
    /// The address: the hash of the public key. Show it with `toBech32m(network)`.
    #[wasm_bindgen(getter = "address")]
    pub fn address(&self) -> PlatformAddressWasm {
        self.address.into()
    }

    /// The private key, in the form `PlatformAddressSigner.addP2pqkhKey` takes. A copy: the
    /// object wipes its own when it is freed (`free()`), the copy is the caller's to clear.
    #[wasm_bindgen(getter = "privateKey")]
    pub fn private_key(&self) -> Vec<u8> {
        self.private_key.to_vec()
    }

    /// The public key the address is the hash of.
    #[wasm_bindgen(getter = "publicKey")]
    pub fn public_key(&self) -> Vec<u8> {
        self.public_key.clone()
    }

    /// The derivation path, `m/9'/coin_type'/17'/account'/0'/key_type'/index'`.
    #[wasm_bindgen(getter = "path")]
    pub fn path(&self) -> String {
        self.path.clone()
    }
}

/// A run of post-quantum `P2PQKH` platform addresses of a wallet and a signer holding their
/// private keys.
#[wasm_bindgen(js_name = "P2pqkhAddressKeys")]
pub struct P2pqkhAddressKeysWasm {
    addresses: Vec<PlatformAddress>,
    signer: PlatformAddressSignerWasm,
}

#[wasm_bindgen(js_class = P2pqkhAddressKeys)]
impl P2pqkhAddressKeysWasm {
    /// The addresses, in index order.
    #[wasm_bindgen(getter = "addresses")]
    pub fn addresses(&self) -> Vec<PlatformAddressWasm> {
        self.addresses
            .iter()
            .copied()
            .map(PlatformAddressWasm::from)
            .collect()
    }

    /// A signer holding the addresses' private keys, for the transitions that spend from them.
    /// Add the keys of `P2PKH` inputs to it with `addKey` for a transition that spends from
    /// both kinds.
    #[wasm_bindgen(getter = "signer")]
    pub fn signer(&self) -> PlatformAddressSignerWasm {
        self.signer.clone()
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Derives from a wallet's BIP39 seed (or mnemonic) the key of the post-quantum `P2PQKH`
    /// platform address at an index of a platform payment account, as every Dash wallet derives
    /// it: the address, its private key, its public key and its path. The key type defaults to
    /// `ML_DSA_65`; one an address may not use is refused.
    #[wasm_bindgen(js_name = "deriveP2pqkhAddressKey")]
    pub fn derive_p2pqkh_address_key(
        options: DeriveP2pqkhAddressKeyOptionsJs,
    ) -> Result<DerivedP2pqkhAddressKeyWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let seed = seed_from_options(&options)?;
        let key = derive_p2pqkh_address_key(
            &seed,
            network_from_options(&options)?,
            account_from_options(&options)?,
            key_type_from_options(&options)?,
            u32_from_options(&options, "index")?,
        )?;
        Ok(DerivedP2pqkhAddressKeyWasm {
            address: key.address(),
            public_key: key.public_key.data().to_vec(),
            private_key: key.private_key,
            path: key.path,
        })
    }

    /// Derives `count` post-quantum `P2PQKH` platform addresses of a wallet, from `startIndex`
    /// on, and a signer holding their private keys, which never leave it. The signer spends
    /// with a witness that carries the public key and does not ask to store it.
    #[wasm_bindgen(js_name = "p2pqkhAddressKeys")]
    pub fn p2pqkh_address_keys(
        options: P2pqkhAddressKeysOptionsJs,
    ) -> Result<P2pqkhAddressKeysWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let seed = seed_from_options(&options)?;
        let key_type = key_type_from_options(&options)?;
        let start_index = try_from_options_optional_with(&options, "startIndex", |v| {
            try_to_u32(v, "startIndex")
        })?
        .unwrap_or(0);
        let keys = derive_p2pqkh_address_keys(
            &seed,
            network_from_options(&options)?,
            account_from_options(&options)?,
            key_type,
            start_index,
            u32_from_options(&options, "count")?,
        )?;
        let mut signer = PlatformAddressSignerWasm::default();
        let mut addresses = Vec::with_capacity(keys.len());
        for key in keys {
            addresses.push(key.address());
            signer.add_p2pqkh_key_with_private_key(key_type, key.private_key)?;
        }
        Ok(P2pqkhAddressKeysWasm { addresses, signer })
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod binding_tests {
    use super::*;
    use bip39::Mnemonic;
    use dash_sdk::dpp::address_funds::{AddressPublicKey, AddressWitness, P2pqkhWitnessForm};
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::identity::signer::Signer;
    use js_sys::{Object, Reflect, Uint8Array};
    use std::future::Future;
    use std::task::{Context, Poll, Waker};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_test::wasm_bindgen_test;

    // key-wallet's `derivation_hardened` test mnemonic
    const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon about";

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

    /// The first ML-DSA-65 address of account 0 of the test mnemonic, as dpp and the Rust
    /// wallet pin it, from the seed and from the mnemonic.
    #[wasm_bindgen_test]
    fn should_derive_the_address_every_wallet_pins() {
        for source in [("seed", seed()), ("mnemonic", MNEMONIC.into())] {
            let key = WasmSdk::derive_p2pqkh_address_key(
                object(&[source, ("network", "testnet".into()), ("index", 0.into())])
                    .unchecked_into(),
            )
            .expect("derives");
            let address: PlatformAddress = key.address().into();
            assert_eq!(
                address.to_bech32m_string(Network::Testnet),
                "tdash1qrv4hh670q82jcra9j5nhh4hfv6gctws9ygh73dwj8jygakmg3k52zpkezw"
            );
            assert_eq!(key.path(), "m/9'/1'/17'/0'/0'/5'/0'");
            assert_eq!(key.private_key().len(), 32);
        }
    }

    #[wasm_bindgen_test]
    fn should_refuse_a_key_type_an_address_may_not_use() {
        assert!(WasmSdk::derive_p2pqkh_address_key(
            object(&[
                ("seed", seed()),
                ("network", "testnet".into()),
                ("keyType", "ecdsa_secp256k1".into()),
                ("index", 0.into()),
            ])
            .unchecked_into(),
        )
        .is_err());
    }

    /// A run of addresses and a signer that spends from each with a witness carrying the
    /// public key, verified under the address's key: derivation and signing run on wasm32, as
    /// an app runs them.
    #[wasm_bindgen_test]
    fn should_derive_a_run_of_addresses_and_sign_a_witness_for_each() {
        let keys = WasmSdk::p2pqkh_address_keys(
            object(&[
                ("mnemonic", MNEMONIC.into()),
                ("network", "testnet".into()),
                ("startIndex", 1.into()),
                ("count", 3.into()),
            ])
            .unchecked_into(),
        )
        .expect("derives");
        let signer = keys.signer();
        let addresses: Vec<PlatformAddress> =
            keys.addresses().into_iter().map(Into::into).collect();
        assert_eq!(addresses.len(), 3);
        assert_eq!(signer.key_count(), 3);
        for (address, index) in addresses.iter().zip(1..) {
            let alone = WasmSdk::derive_p2pqkh_address_key(
                object(&[
                    ("seed", seed()),
                    ("network", "testnet".into()),
                    ("index", index.into()),
                ])
                .unchecked_into(),
            )
            .expect("derives");
            assert_eq!(*address, PlatformAddress::from(alone.address()));

            let witness =
                ready(signer.sign_create_witness(address, b"signable")).expect("a witness");
            let AddressWitness::P2pqkh {
                key_type,
                public_key,
                signature,
                store_public_key,
            } = witness
            else {
                panic!("expected a P2pqkh witness");
            };
            assert!(!store_public_key);
            let public_key =
                AddressPublicKey::new(key_type, public_key).expect("an address public key");
            assert_eq!(public_key.address(), *address);
            public_key
                .verify_witness_signature(
                    P2pqkhWitnessForm::CarriesPublicKey,
                    b"signable",
                    signature.as_slice(),
                )
                .expect("the signature verifies");
        }
    }
}
