//! The public keys Platform addresses have stored (`getAddressesPublicKeys`, protocol version
//! 16).
//!
//! A P2PQKH address can store the public key it is the hash of. A spend from it can then carry
//! a short witness, the signature without the key. A wallet reads what its addresses have
//! stored to choose the witness form. The query, its protocol version gate, its limit on the
//! number of addresses and the proof check are the Rust SDK's
//! (`dash_sdk::platform::address_public_keys`); this module turns JavaScript addresses into the
//! request and the answer into JavaScript values.

use crate::error::WasmSdkError;
use crate::impl_wasm_serde_conversions;
use crate::queries::ProofMetadataResponseWasm;
use crate::sdk::WasmSdk;
use dash_sdk::dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dash_sdk::platform::address_public_keys::AddressPublicKeys;
use dash_sdk::platform::FetchMany;
use js_sys::{Map, Uint8Array};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsValue;
use wasm_dpp2::enums::keys::key_type::KeyTypeWasm;
use wasm_dpp2::utils::try_to_vec;
use wasm_dpp2::{PlatformAddressLikeArrayJs, PlatformAddressWasm};

/// The public key a P2PQKH Platform address has stored: the key type and the encoded public
/// key the address is the hash of.
///
/// A transparent wrapper of dpp's `AddressPublicKey`, whose serde form is the form of
/// `toObject` and `toJSON`: `{ keyType, data }`, the key type as its number. `fromObject` and
/// `fromJSON` read it through `AddressPublicKey::new`, which owns the rule for which key types
/// and key sizes an address takes.
#[wasm_bindgen(js_name = "PlatformAddressPublicKey")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlatformAddressPublicKeyWasm(AddressPublicKey);

impl From<AddressPublicKey> for PlatformAddressPublicKeyWasm {
    fn from(public_key: AddressPublicKey) -> Self {
        PlatformAddressPublicKeyWasm(public_key)
    }
}

#[wasm_bindgen(js_class = PlatformAddressPublicKey)]
impl PlatformAddressPublicKeyWasm {
    /// Returns the P2PQKH address of the key: the hash of the key type and the key.
    #[wasm_bindgen(getter = "address")]
    pub fn address(&self) -> PlatformAddressWasm {
        self.0.address().into()
    }

    /// Returns the name of the key type: "ML_DSA_65", "SLH_DSA_SHA2_128S" or
    /// "ML_DSA_65_ECDSA_P384".
    #[wasm_bindgen(getter = "keyType")]
    pub fn key_type(&self) -> String {
        KeyTypeWasm::from(self.0.key_type()).into()
    }

    /// Returns the key type as a KeyType enum value.
    #[wasm_bindgen(getter = "keyTypeNumber")]
    pub fn key_type_number(&self) -> KeyTypeWasm {
        KeyTypeWasm::from(self.0.key_type())
    }

    /// Returns the encoded public key (1,952 bytes for an ML-DSA-65 key).
    #[wasm_bindgen(getter = "data")]
    pub fn data(&self) -> Uint8Array {
        Uint8Array::from(self.0.data().as_slice())
    }
}

impl_wasm_serde_conversions!(PlatformAddressPublicKeyWasm, PlatformAddressPublicKey);

/// The set of addresses a JavaScript array names.
fn platform_addresses(
    addresses: PlatformAddressLikeArrayJs,
) -> Result<BTreeSet<PlatformAddress>, WasmSdkError> {
    Ok(
        try_to_vec::<PlatformAddressWasm, _, _>(addresses, "addresses", "address")?
            .into_iter()
            .collect(),
    )
}

/// The SDK's answer as a JavaScript `Map`: one entry for every address the answer holds, in
/// the answer's order, keyed by the hex-encoded address bytes as `getAddressesInfos` keys its
/// map, with `undefined` for an address that stores no key.
fn public_keys_map(public_keys: AddressPublicKeys) -> Map {
    let map = Map::new();
    for (address, public_key) in public_keys {
        let key: JsValue = PlatformAddressWasm::from(address).to_hex().into();
        let value = public_key
            .map(PlatformAddressPublicKeyWasm::from)
            .map_or(JsValue::UNDEFINED, JsValue::from);
        map.set(&key, &value);
    }
    map
}

#[wasm_bindgen]
impl WasmSdk {
    /// Fetches the public keys Platform addresses have stored (protocol version 16).
    ///
    /// A P2PQKH address can store the public key it is the hash of; a spend from it can then
    /// leave the key out of its witness. Every address asked for is answered: its stored key,
    /// or undefined when it stores none. Only a P2PQKH address stores a key, so an address of
    /// another type is always answered with undefined. The answer is always verified against
    /// a proof. A node answers a limited number of addresses in one request (100).
    ///
    /// @param addresses - Array of platform addresses to query
    /// @returns Map of hex-encoded address bytes to PlatformAddressPublicKey (or undefined for
    /// an address that stores no key)
    #[wasm_bindgen(
        js_name = "getAddressesPublicKeys",
        unchecked_return_type = "Map<string, PlatformAddressPublicKey | undefined>"
    )]
    pub async fn get_addresses_public_keys(
        &self,
        addresses: PlatformAddressLikeArrayJs,
    ) -> Result<Map, WasmSdkError> {
        let public_keys: AddressPublicKeys =
            AddressPublicKey::fetch_many(self.as_ref(), platform_addresses(addresses)?).await?;

        Ok(public_keys_map(public_keys))
    }

    /// Fetches the public keys Platform addresses have stored (protocol version 16), with the
    /// proof and the metadata of the answer.
    ///
    /// @param addresses - Array of platform addresses to query
    /// @returns ProofMetadataResponse containing Map of hex-encoded address bytes to
    /// PlatformAddressPublicKey (or undefined for an address that stores no key)
    #[wasm_bindgen(
        js_name = "getAddressesPublicKeysWithProofInfo",
        unchecked_return_type = "ProofMetadataResponseTyped<Map<string, PlatformAddressPublicKey | undefined>>"
    )]
    pub async fn get_addresses_public_keys_with_proof_info(
        &self,
        addresses: PlatformAddressLikeArrayJs,
    ) -> Result<ProofMetadataResponseWasm, WasmSdkError> {
        let (public_keys, metadata, proof): (AddressPublicKeys, _, _) =
            AddressPublicKey::fetch_many_with_metadata_and_proof(
                self.as_ref(),
                platform_addresses(addresses)?,
                None,
            )
            .await?;

        Ok(ProofMetadataResponseWasm::from_sdk_parts(
            public_keys_map(public_keys),
            metadata,
            proof,
        ))
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod wasm_tests {
    use super::*;
    use base64::prelude::{Engine, BASE64_STANDARD};
    use dash_sdk::dpp::identity::KeyType;
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::SdkBuilder;
    use js_sys::{Array, Reflect};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_test::wasm_bindgen_test;

    /// An ML-DSA-65 public key. Any 1,952 bytes are one, so none is generated here: these
    /// tests are about what crosses to JavaScript, not about the key pair.
    fn ml_dsa_65_key() -> AddressPublicKey {
        let data: Vec<u8> = (0..1952u32).map(|i| (i % 251) as u8).collect();
        AddressPublicKey::new(KeyType::ML_DSA_65, data).expect("an ML-DSA-65 public key")
    }

    /// An ML-DSA-65 + ECDSA P-384 composite public key: 1,952 bytes of ML-DSA-65 key, then a
    /// compressed point of the P-384 curve, here its generator, whose y coordinate is odd.
    fn composite_key() -> AddressPublicKey {
        const GENERATOR_X: &str =
            "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a38\
                                   5502f25dbf55296c3a545e3872760ab7";
        let mut data: Vec<u8> = (0..1952u32).map(|i| (i % 241) as u8).collect();
        data.push(0x03);
        data.extend(hex::decode(GENERATOR_X).expect("the generator's x coordinate"));
        AddressPublicKey::new(KeyType::ML_DSA_65_ECDSA_P384, data)
            .expect("an ML-DSA-65 + ECDSA P-384 public key")
    }

    fn hex_key(address: PlatformAddress) -> JsValue {
        hex::encode(address.to_bytes()).into()
    }

    /// The addresses as the bytes JavaScript passes, in the order given.
    fn js_addresses(addresses: &[PlatformAddress]) -> PlatformAddressLikeArrayJs {
        let array = Array::new();
        for address in addresses {
            array.push(&Uint8Array::from(address.to_bytes().as_slice()));
        }
        JsValue::from(array).unchecked_into()
    }

    /// An SDK that answers the query for `addresses` with the stored key of `public_key` and
    /// with none for every other address.
    async fn sdk_answering(
        addresses: &[PlatformAddress],
        public_key: &AddressPublicKey,
    ) -> WasmSdk {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock SDK");
        let asked: BTreeSet<PlatformAddress> = addresses.iter().copied().collect();
        let answer: AddressPublicKeys = asked
            .iter()
            .map(|address| {
                let stored = (*address == public_key.address()).then(|| public_key.clone());
                (*address, stored)
            })
            .collect();
        sdk.mock()
            .expect_fetch_many(asked, Some(answer))
            .await
            .expect("the answer is registered");
        WasmSdk::new_for_testing(sdk, None)
    }

    /// `value` is the `PlatformAddressPublicKey` of `public_key`: its key type by name and by
    /// number, its bytes and its address.
    fn assert_stored_key(value: &JsValue, public_key: &AddressPublicKey) {
        let get = |name: &str| Reflect::get(value, &name.into()).expect("a property");
        let name = match public_key.key_type() {
            KeyType::ML_DSA_65 => "ML_DSA_65",
            KeyType::ML_DSA_65_ECDSA_P384 => "ML_DSA_65_ECDSA_P384",
            other => panic!("no fixture of key type {other}"),
        };
        assert_eq!(get("keyType").as_string().as_deref(), Some(name));
        assert_eq!(
            get("keyTypeNumber").as_f64(),
            Some(f64::from(public_key.key_type() as u8))
        );
        assert_eq!(
            get("data").unchecked_into::<Uint8Array>().to_vec(),
            public_key.data().to_vec()
        );
        let address = get("address");
        let to_hex: js_sys::Function = Reflect::get(&address, &"toHex".into())
            .expect("toHex")
            .unchecked_into();
        assert_eq!(
            to_hex.call0(&address).expect("the address as hex"),
            hex_key(public_key.address())
        );
    }

    /// Addresses given out of order and twice are asked as one set, and each is answered:
    /// the stored key, or `undefined` for a P2PQKH address without one and for an address of
    /// another type.
    #[wasm_bindgen_test]
    async fn should_answer_each_address_with_its_stored_key_or_undefined() {
        let public_key = ml_dsa_65_key();
        let without_key = PlatformAddress::P2pqkh([3; 32]);
        let classical = PlatformAddress::P2pkh([1; 20]);
        let asked = [without_key, public_key.address(), classical, without_key];
        let sdk = sdk_answering(&asked, &public_key).await;

        let map = sdk
            .get_addresses_public_keys(js_addresses(&asked))
            .await
            .expect("the stored keys");

        assert_eq!(map.size(), 3);
        assert_stored_key(&map.get(&hex_key(public_key.address())), &public_key);
        for address in [without_key, classical] {
            assert!(map.has(&hex_key(address)), "{address:?} is answered");
            assert!(map.get(&hex_key(address)).is_undefined());
        }
    }

    #[wasm_bindgen_test]
    async fn should_answer_the_same_map_with_the_proof_and_the_metadata() {
        let public_key = ml_dsa_65_key();
        let without_key = PlatformAddress::P2pqkh([3; 32]);
        let asked = [public_key.address(), without_key];
        let sdk = sdk_answering(&asked, &public_key).await;

        let response = sdk
            .get_addresses_public_keys_with_proof_info(js_addresses(&asked))
            .await
            .expect("the stored keys with their proof");

        let map: Map = response.data().unchecked_into();
        assert_eq!(map.size(), 2);
        assert_stored_key(&map.get(&hex_key(public_key.address())), &public_key);
        assert!(map.get(&hex_key(without_key)).is_undefined());
    }

    /// A stored composite key crosses to JavaScript whole: key type 11, its 2,001 bytes and
    /// the address asked for, and it reads back from its object and JSON forms.
    #[wasm_bindgen_test]
    async fn should_answer_and_round_trip_a_stored_composite_key() {
        let public_key = composite_key();
        assert_eq!(public_key.data().len(), 2001);
        let asked = [public_key.address()];
        let sdk = sdk_answering(&asked, &public_key).await;

        let map = sdk
            .get_addresses_public_keys(js_addresses(&asked))
            .await
            .expect("the stored key");

        let stored = map.get(&hex_key(public_key.address()));
        assert_stored_key(&stored, &public_key);

        let wrapper = PlatformAddressPublicKeyWasm::from(public_key.clone());
        let object = wrapper.to_object().expect("the object form");
        assert_eq!(
            Reflect::get(&object, &"keyType".into())
                .expect("keyType")
                .as_f64(),
            Some(11.0)
        );
        assert_eq!(
            PlatformAddressPublicKeyWasm::from_object(object.unchecked_into())
                .expect("a key from its object form"),
            wrapper
        );
        let json = wrapper.to_json().expect("the JSON form");
        assert_eq!(
            Reflect::get(&json, &"data".into())
                .expect("data")
                .as_string(),
            Some(BASE64_STANDARD.encode(public_key.data().as_slice()))
        );
        assert_eq!(
            PlatformAddressPublicKeyWasm::from_json(json.unchecked_into())
                .expect("a key from its JSON form"),
            wrapper
        );
    }

    #[wasm_bindgen_test]
    async fn should_refuse_what_is_not_an_array_of_addresses() {
        let public_key = ml_dsa_65_key();
        let sdk = sdk_answering(&[public_key.address()], &public_key).await;

        let not_an_address = Array::of1(&Uint8Array::from([0xFFu8; 5].as_slice()).into());
        let error = sdk
            .get_addresses_public_keys(JsValue::from(not_an_address).unchecked_into())
            .await
            .expect_err("five bytes are no address");
        assert!(
            error.message().contains("Invalid address"),
            "{}",
            error.message()
        );
    }

    fn own_keys(value: &JsValue) -> Vec<String> {
        js_sys::Object::keys(value.unchecked_ref())
            .iter()
            .filter_map(|key| key.as_string())
            .collect()
    }

    /// The object form is dpp's serde form with the key as a `Uint8Array`, and it reads back
    /// to the same key.
    #[wasm_bindgen_test]
    fn should_write_and_read_the_object_form() {
        let key = ml_dsa_65_key();
        let public_key = PlatformAddressPublicKeyWasm::from(key.clone());

        let object = public_key.to_object().expect("the object form");

        assert_eq!(own_keys(&object), ["keyType", "data"]);
        let get = |name: &str| Reflect::get(&object, &name.into()).expect("a property");
        assert_eq!(
            get("keyType").as_f64(),
            Some(f64::from(KeyType::ML_DSA_65 as u8))
        );
        let data = get("data");
        assert!(data.is_instance_of::<Uint8Array>(), "{data:?}");
        assert_eq!(
            data.unchecked_into::<Uint8Array>().to_vec(),
            key.data().to_vec()
        );

        let read = PlatformAddressPublicKeyWasm::from_object(object.unchecked_into())
            .expect("a key from its object form");
        assert_eq!(read, public_key);
    }

    /// The JSON form is dpp's serde form with the key as base64, and it reads back to the
    /// same key.
    #[wasm_bindgen_test]
    fn should_write_and_read_the_json_form() {
        let key = ml_dsa_65_key();
        let public_key = PlatformAddressPublicKeyWasm::from(key.clone());

        let json = public_key.to_json().expect("the JSON form");

        assert_eq!(own_keys(&json), ["keyType", "data"]);
        let get = |name: &str| Reflect::get(&json, &name.into()).expect("a property");
        assert_eq!(
            get("keyType").as_f64(),
            Some(f64::from(KeyType::ML_DSA_65 as u8))
        );
        assert_eq!(
            get("data").as_string(),
            Some(BASE64_STANDARD.encode(key.data().as_slice()))
        );

        let read = PlatformAddressPublicKeyWasm::from_json(json.unchecked_into())
            .expect("a key from its JSON form");
        assert_eq!(read, public_key);
    }

    /// Reading goes through dpp's checked constructor: a key one byte short is refused in
    /// both forms.
    #[wasm_bindgen_test]
    fn should_refuse_a_form_dpp_refuses() {
        let key = ml_dsa_65_key();
        let short = &key.data().as_slice()[..1951];

        let object = js_sys::Object::new();
        Reflect::set(&object, &"keyType".into(), &JsValue::from(5u8)).expect("set");
        Reflect::set(&object, &"data".into(), &Uint8Array::from(short).into()).expect("set");
        assert!(PlatformAddressPublicKeyWasm::from_object(object).is_err());

        let json = js_sys::Object::new();
        Reflect::set(&json, &"keyType".into(), &JsValue::from(5u8)).expect("set");
        Reflect::set(&json, &"data".into(), &BASE64_STANDARD.encode(short).into()).expect("set");
        assert!(PlatformAddressPublicKeyWasm::from_json(json).is_err());
    }
}
