//! Bindings for a wallet's post-quantum `P2pqkh` platform addresses: the key of an address,
//! derived from the wallet's BIP39 seed, and a run of addresses, whose keys go to the caller's
//! signer.
//!
//! The SDK decides the derivation and its defaults (`dash_sdk::platform::address_keys`, which
//! derives with dpp's `address_funds::hardened_derivation`, the rule the Rust wallet follows
//! too), so one mnemonic owns the same addresses in every client. These functions only convert
//! their arguments, results and errors.

use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::wallet::seed_source::{network_from_options, seed_from_options, u32_from_options};
use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::identity::KeyType;
use dash_sdk::platform::address_keys::{derive_p2pqkh_address_key, derive_p2pqkh_address_keys};
use js_sys::{Array, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_dpp2::enums::keys::key_type::KeyTypeWasm;
use wasm_dpp2::utils::{try_from_options_optional_mut, try_from_options_optional_with, try_to_u32};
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
  /** The platform payment account. The SDK's default (0) when omitted. */
  account?: number;
  /** The address key's type. The SDK's default (`ML_DSA_65`) when omitted. */
  keyType?: KeyTypeLike;
  /** The address's index, an integer below 2^31. */
  index: number;
};

/**
 * Options for deriving a run of post-quantum (`P2PQKH`) platform addresses of a wallet.
 */
export type P2pqkhAddressesOptions = WalletSeedSource & {
  /** The network the addresses are for. */
  network: NetworkLike;
  /** The platform payment account. The SDK's default (0) when omitted. */
  account?: number;
  /** The address key type. The SDK's default (`ML_DSA_65`) when omitted. */
  keyType?: KeyTypeLike;
  /** The first address index. 0 when omitted. */
  startIndex?: number;
  /** How many addresses, at most 100 per call. */
  count: number;
  /**
   * A signer to add the addresses' private keys to, for the transitions that spend from them.
   * The keys go into this object, which the caller keeps and frees; when omitted, no private
   * key is kept.
   */
  signer?: PlatformAddressSigner;
};
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "DeriveP2pqkhAddressKeyOptions")]
    pub type DeriveP2pqkhAddressKeyOptionsJs;

    #[wasm_bindgen(typescript_type = "P2pqkhAddressesOptions")]
    pub type P2pqkhAddressesOptionsJs;
}

/// The options' `account`, if given.
fn account_from_options(options: &JsValue) -> Result<Option<u32>, WasmSdkError> {
    Ok(try_from_options_optional_with(
        options,
        "account",
        |value| try_to_u32(value, "account"),
    )?)
}

/// The options' `keyType`, if given.
fn key_type_from_options(options: &JsValue) -> Result<Option<KeyType>, WasmSdkError> {
    Ok(
        try_from_options_optional_with(options, "keyType", |value| KeyTypeWasm::try_from(value))?
            .map(KeyType::from),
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

    /// The private key, in the form `PlatformAddressSigner.addP2pqkhKey` takes. A copy made
    /// straight into JavaScript memory, so no unwiped copy is left in the module's: the object
    /// wipes its own when it is freed (`free()`), the copy is the caller's to clear.
    #[wasm_bindgen(getter = "privateKey")]
    pub fn private_key(&self) -> Uint8Array {
        Uint8Array::from(self.private_key.as_slice())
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

#[wasm_bindgen]
impl WasmSdk {
    /// Derives from a wallet's BIP39 seed (or mnemonic) the key of the post-quantum `P2PQKH`
    /// platform address at an index of a platform payment account, as every Dash wallet derives
    /// it: the address, its private key, its public key and its path. The account and the key
    /// type default to the SDK's (0, `ML_DSA_65`); a key type an address may not use is
    /// refused.
    #[wasm_bindgen(js_name = "deriveP2pqkhAddressKey")]
    pub fn derive_p2pqkh_address_key(
        options: DeriveP2pqkhAddressKeyOptionsJs,
    ) -> Result<DerivedP2pqkhAddressKeyWasm, WasmSdkError> {
        let options: JsValue = options.into();
        let network = network_from_options(&options)?;
        let account = account_from_options(&options)?;
        let key_type = key_type_from_options(&options)?;
        let index = u32_from_options(&options, "index")?;
        // The secret last, so no other read runs while it is held.
        let seed = seed_from_options(&options)?;
        let key = derive_p2pqkh_address_key(&seed, network, account, key_type, index)?;
        Ok(DerivedP2pqkhAddressKeyWasm {
            address: key.address(),
            public_key: key.public_key.data().to_vec(),
            private_key: key.private_key,
            path: key.path,
        })
    }

    /// Derives `count` post-quantum `P2PQKH` platform addresses of a wallet (at most 100 per
    /// call), from `startIndex` on, and resolves to them in index order. With a `signer`, the
    /// addresses' private keys are added to that signer, the caller's own object, which then
    /// spends from them with a witness that carries the public key and does not ask to store
    /// it; no private key leaves wasm memory.
    #[wasm_bindgen(
        js_name = "p2pqkhAddresses",
        unchecked_return_type = "Array<PlatformAddress>"
    )]
    pub fn p2pqkh_addresses(options: P2pqkhAddressesOptionsJs) -> Result<Array, WasmSdkError> {
        let options: JsValue = options.into();
        let network = network_from_options(&options)?;
        let account = account_from_options(&options)?;
        let key_type = key_type_from_options(&options)?;
        let start_index = try_from_options_optional_with(&options, "startIndex", |value| {
            try_to_u32(value, "startIndex")
        })?;
        let count = u32_from_options(&options, "count")?;
        // Read once; a change through this borrow lands on the caller's own signer.
        let mut signer = try_from_options_optional_mut::<PlatformAddressSignerWasm>(
            &options,
            "signer",
            "PlatformAddressSigner",
        )?;
        // The secret last, so no other read runs while it is held.
        let seed = seed_from_options(&options)?;
        let keys =
            derive_p2pqkh_address_keys(&seed, network, account, key_type, start_index, count)?;
        let addresses = Array::new();
        for key in keys {
            let address = match signer.as_mut() {
                Some(signer) => signer.add_p2pqkh_key_pair(key.public_key, key.private_key),
                None => PlatformAddressWasm::from(key.address()),
            };
            addresses.push(&JsValue::from(address));
        }
        Ok(addresses)
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod binding_tests {
    use super::*;
    use dash_sdk::dpp::address_funds::{AddressPublicKey, AddressWitness, P2pqkhWitnessForm};
    use dash_sdk::dpp::dashcore::Network;
    use dash_sdk::dpp::identity::signer::Signer;
    use dash_sdk::dpp::key_wallet::Mnemonic;
    use js_sys::{Function, Object, Reflect};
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
        let seed = Mnemonic::from_phrase(MNEMONIC)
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

    fn addresses_of(array: &Array) -> Vec<PlatformAddress> {
        array
            .iter()
            .map(|value| {
                PlatformAddressWasm::try_from(&value)
                    .expect("a PlatformAddress")
                    .into()
            })
            .collect()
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
            assert_eq!(key.private_key().length(), 32);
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

    /// A run of addresses whose keys go to the caller's own signer, which spends from each
    /// with a witness carrying the public key, verified under the address's key: derivation
    /// and signing run on wasm32, as an app runs them. Without a signer, the same addresses.
    #[wasm_bindgen_test]
    fn should_add_a_run_of_address_keys_to_the_callers_signer() {
        let signer = PlatformAddressSignerWasm::default();
        let signer_js = JsValue::from(signer);
        let addresses = WasmSdk::p2pqkh_addresses(
            object(&[
                ("mnemonic", MNEMONIC.into()),
                ("network", "testnet".into()),
                ("startIndex", 1.into()),
                ("count", 3.into()),
                ("signer", signer_js.clone()),
            ])
            .unchecked_into(),
        )
        .expect("derives");
        let addresses = addresses_of(&addresses);
        assert_eq!(addresses.len(), 3);

        let without_signer = WasmSdk::p2pqkh_addresses(
            object(&[
                ("seed", seed()),
                ("network", "testnet".into()),
                ("startIndex", 1.into()),
                ("count", 3.into()),
            ])
            .unchecked_into(),
        )
        .expect("derives");
        assert_eq!(addresses_of(&without_signer), addresses);

        let signer = PlatformAddressSignerWasm::try_from(&signer_js).expect("the signer");
        assert_eq!(signer.key_count(), 3);
        for address in &addresses {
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

    /// A `signer` whose read throws is an error, not an omitted signer: no address comes
    /// back without its key installed.
    #[wasm_bindgen_test]
    fn should_refuse_a_signer_option_whose_read_throws() {
        let options = object(&[
            ("seed", seed()),
            ("network", "testnet".into()),
            ("count", 1.into()),
        ]);
        let descriptor = object(&[(
            "get",
            Function::new_no_args("throw new Error('no signer')").into(),
        )]);
        Object::define_property(
            options.unchecked_ref(),
            &JsValue::from_str("signer"),
            descriptor.unchecked_ref(),
        );
        assert!(WasmSdk::p2pqkh_addresses(options.unchecked_into()).is_err());
    }

    #[wasm_bindgen_test]
    fn should_refuse_more_addresses_than_one_call_derives() {
        assert!(WasmSdk::p2pqkh_addresses(
            object(&[
                ("seed", seed()),
                ("network", "testnet".into()),
                ("count", 101.into()),
            ])
            .unchecked_into(),
        )
        .is_err());
    }
}
