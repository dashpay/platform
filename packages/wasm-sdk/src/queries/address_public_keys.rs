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
use dash_sdk::dpp::identity::KeyType;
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
#[wasm_bindgen(js_name = "PlatformAddressPublicKey")]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    into = "PlatformAddressPublicKeySerde",
    try_from = "PlatformAddressPublicKeySerde"
)]
pub struct PlatformAddressPublicKeyWasm(AddressPublicKey);

impl From<AddressPublicKey> for PlatformAddressPublicKeyWasm {
    fn from(public_key: AddressPublicKey) -> Self {
        PlatformAddressPublicKeyWasm(public_key)
    }
}

/// The object and JSON form of a [`PlatformAddressPublicKeyWasm`]:
/// `{ address, keyType, data }`, the key type as its number.
#[dpp_json_convertible_derive::json_safe_fields(crate = "dash_sdk::dpp")]
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlatformAddressPublicKeySerde {
    /// Written for the reader. The address is the hash of the key, so on the way in it is
    /// optional, and one that is given must be that hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<PlatformAddressWasm>,
    key_type: u8,
    data: Vec<u8>,
}

impl From<PlatformAddressPublicKeyWasm> for PlatformAddressPublicKeySerde {
    fn from(public_key: PlatformAddressPublicKeyWasm) -> Self {
        let address = public_key.0.address();
        let (key_type, data) = public_key.0.into_parts();
        PlatformAddressPublicKeySerde {
            address: Some(address.into()),
            key_type: key_type as u8,
            data: data.0,
        }
    }
}

impl TryFrom<PlatformAddressPublicKeySerde> for PlatformAddressPublicKeyWasm {
    type Error = String;

    fn try_from(serde: PlatformAddressPublicKeySerde) -> Result<Self, Self::Error> {
        let key_type = KeyType::try_from(serde.key_type).map_err(|e| e.to_string())?;
        // `AddressPublicKey::new` owns the rule for which key types and key sizes an address
        // takes.
        let public_key = AddressPublicKey::new(key_type, serde.data).map_err(|e| e.to_string())?;
        if let Some(address) = serde.address {
            if PlatformAddress::from(address) != public_key.address() {
                return Err("address is not the address of the public key".to_string());
            }
        }
        Ok(PlatformAddressPublicKeyWasm(public_key))
    }
}

#[wasm_bindgen(js_class = PlatformAddressPublicKey)]
impl PlatformAddressPublicKeyWasm {
    /// Returns the P2PQKH address of the key: the hash of the key type and the key.
    #[wasm_bindgen(getter = "address")]
    pub fn address(&self) -> PlatformAddressWasm {
        self.0.address().into()
    }

    /// Returns the name of the key type, "ML_DSA_65" or "SLH_DSA_SHA2_128S".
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ml_dsa_65_key() -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
            .expect("an ML-DSA-65 public key")
    }

    fn serde_form(public_key: &AddressPublicKey) -> PlatformAddressPublicKeySerde {
        PlatformAddressPublicKeyWasm::from(public_key.clone()).into()
    }

    #[test]
    fn should_write_the_address_the_key_type_number_and_the_key() {
        let public_key = ml_dsa_65_key();
        let serde = serde_form(&public_key);

        assert_eq!(
            serde.address.map(PlatformAddress::from),
            Some(public_key.address())
        );
        assert_eq!(serde.key_type, KeyType::ML_DSA_65 as u8);
        assert_eq!(serde.data, public_key.data().to_vec());
    }

    #[test]
    fn should_read_a_key_with_or_without_its_address() {
        let public_key = ml_dsa_65_key();

        let with_address = PlatformAddressPublicKeyWasm::try_from(serde_form(&public_key))
            .expect("a key with its address");
        assert_eq!(with_address.0, public_key);

        let mut serde = serde_form(&public_key);
        serde.address = None;
        let without_address =
            PlatformAddressPublicKeyWasm::try_from(serde).expect("a key without an address");
        assert_eq!(without_address.0, public_key);
    }

    /// The rules are `AddressPublicKey::new`'s; what is checked here is that reading goes
    /// through it, and that a given address must be the key's.
    #[test]
    fn should_refuse_what_is_not_the_public_key_of_its_address() {
        let public_key = ml_dsa_65_key();

        let mut another_address = serde_form(&public_key);
        another_address.address = Some(PlatformAddress::P2pqkh([9; 32]).into());
        assert_eq!(
            PlatformAddressPublicKeyWasm::try_from(another_address).unwrap_err(),
            "address is not the address of the public key"
        );

        let mut short_key = serde_form(&public_key);
        short_key.data.pop();
        assert!(PlatformAddressPublicKeyWasm::try_from(short_key).is_err());

        let mut classical_key_type = serde_form(&public_key);
        classical_key_type.key_type = KeyType::ECDSA_SECP256K1 as u8;
        assert!(PlatformAddressPublicKeyWasm::try_from(classical_key_type).is_err());

        let mut unknown_key_type = serde_form(&public_key);
        unknown_key_type.key_type = u8::MAX;
        assert!(PlatformAddressPublicKeyWasm::try_from(unknown_key_type).is_err());
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod wasm_tests {
    use super::*;
    use dash_sdk::dpp::version::PlatformVersion;
    use dash_sdk::SdkBuilder;
    use js_sys::{Array, Reflect};
    use wasm_bindgen::JsCast;
    use wasm_bindgen_test::wasm_bindgen_test;

    fn ml_dsa_65_key() -> AddressPublicKey {
        AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &[7; 32])
            .expect("an ML-DSA-65 public key")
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

    fn assert_stored_key(value: &JsValue, public_key: &AddressPublicKey) {
        let get = |name: &str| Reflect::get(value, &name.into()).expect("a property");
        assert_eq!(get("keyType").as_string().as_deref(), Some("ML_DSA_65"));
        assert_eq!(
            get("keyTypeNumber").as_f64(),
            Some(f64::from(KeyType::ML_DSA_65 as u8))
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

    /// The object and JSON forms go through the same checked constructor as the answer.
    #[wasm_bindgen_test]
    fn should_round_trip_through_its_object_form() {
        let public_key = PlatformAddressPublicKeyWasm::from(ml_dsa_65_key());

        let object = public_key.to_object().expect("the object form");
        let read = PlatformAddressPublicKeyWasm::from_object(object.unchecked_into())
            .expect("a key from its object form");

        assert_eq!(read, public_key);
    }
}
