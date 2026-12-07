use crate::core::network::NetworkLikeJs;
use crate::enums::keys::key_type::KeyTypeLikeJs;
use crate::error::{WasmDppError, WasmDppResult};
use crate::impl_wasm_type_info;
use crate::utils::IntoWasm;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::dashcore::Network;
use js_sys::Uint8Array;
use serde::de::{self, Error, MapAccess, Visitor};
use serde::ser::Serializer;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value as JsonValue;
use std::fmt;
use wasm_bindgen::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[wasm_bindgen(js_name = "PlatformAddress")]
pub struct PlatformAddressWasm(PlatformAddress);

#[wasm_bindgen(typescript_custom_section)]
const PLATFORM_ADDRESS_TS_HELPERS: &str = r#"
/**
 * A Platform address can be provided as:
 * - A PlatformAddress object
 * - A Uint8Array (type byte + hash: 21 bytes for P2PKH and P2SH, 33 for P2PQKH and P2PQSH)
 * - A bech32m string (e.g., "dash1..." or "tdash1...")
 */
export type PlatformAddressLike = PlatformAddress | Uint8Array | string;

/**
 * An array of Platform addresses.
 */
export type PlatformAddressLikeArray = Array<PlatformAddressLike>;
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "PlatformAddressLike")]
    pub type PlatformAddressLikeJs;

    #[wasm_bindgen(typescript_type = "PlatformAddressLikeArray")]
    pub type PlatformAddressLikeArrayJs;
}

impl TryFrom<PlatformAddressLikeJs> for PlatformAddressWasm {
    type Error = WasmDppError;
    fn try_from(value: PlatformAddressLikeJs) -> Result<Self, Self::Error> {
        let js_value: JsValue = value.into();
        PlatformAddressWasm::try_from(js_value)
    }
}

impl TryFrom<PlatformAddressLikeJs> for PlatformAddress {
    type Error = WasmDppError;
    fn try_from(value: PlatformAddressLikeJs) -> Result<Self, Self::Error> {
        let wasm: PlatformAddressWasm = value.try_into()?;
        Ok(PlatformAddress::from(wasm))
    }
}

impl From<PlatformAddressWasm> for PlatformAddress {
    fn from(address: PlatformAddressWasm) -> Self {
        address.0
    }
}

impl From<PlatformAddress> for PlatformAddressWasm {
    fn from(address: PlatformAddress) -> Self {
        PlatformAddressWasm(address)
    }
}

impl From<&PlatformAddressWasm> for PlatformAddress {
    fn from(address: &PlatformAddressWasm) -> Self {
        address.0
    }
}

impl TryFrom<&[u8]> for PlatformAddressWasm {
    type Error = WasmDppError;

    fn try_from(value: &[u8]) -> Result<Self, Self::Error> {
        PlatformAddress::from_bytes_exact(value)
            .map(PlatformAddressWasm)
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))
    }
}

impl TryFrom<JsValue> for PlatformAddressWasm {
    type Error = WasmDppError;

    fn try_from(value: JsValue) -> Result<Self, Self::Error> {
        if value.is_undefined() || value.is_null() {
            return Err(WasmDppError::invalid_argument(
                "the platform address cannot be null or undefined",
            ));
        }

        // Check if it's already a PlatformAddressWasm
        if let Ok(existing) = value
            .clone()
            .to_wasm::<PlatformAddressWasm>("PlatformAddress")
        {
            return Ok(*existing);
        }

        // Try parsing as string (bech32m)
        if let Some(string) = value.as_string() {
            return PlatformAddressWasm::try_from(string.as_str());
        }

        // Try parsing as bytes
        if value.is_instance_of::<js_sys::Uint8Array>() || value.is_array() {
            let uint8_array = Uint8Array::from(value.clone());
            let bytes = uint8_array.to_vec();

            // The bytes must be one address and nothing more (21 bytes for P2PKH and P2SH, 33
            // for P2PQKH). `from_bytes` decodes via bincode, which does NOT require full-slice
            // consumption, so an over-length buffer with a valid prefix would otherwise be
            // silently truncated. Since `surplus_output` is part of the signed
            // `ShieldFromAssetLock` transition body, a caller passing extra bytes would sign over
            // the truncated prefix, routing funds to a different destination with a still-valid
            // signature. `from_bytes_exact` is rs-dpp's check of that.
            return PlatformAddress::from_bytes_exact(&bytes)
                .map(PlatformAddressWasm)
                .map_err(|e| WasmDppError::invalid_argument(e.to_string()));
        }

        Err(WasmDppError::invalid_argument(
            "Invalid platform address. Expected PlatformAddress, Uint8Array, or bech32m string",
        ))
    }
}

impl TryFrom<&JsValue> for PlatformAddressWasm {
    type Error = WasmDppError;

    fn try_from(value: &JsValue) -> Result<Self, Self::Error> {
        PlatformAddressWasm::try_from(value.clone())
    }
}

impl TryFrom<&str> for PlatformAddressWasm {
    type Error = WasmDppError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        // Try parsing as bech32m string first (e.g., "dash1..." or "tdash1...")
        if let Ok(addr) = PlatformAddress::from_bech32m_string(value) {
            return Ok(PlatformAddressWasm(addr));
        }

        // Fall back to hex decoding for compatibility with serialized format
        let bytes = hex::decode(value).map_err(|e| {
            WasmDppError::invalid_argument(format!(
                "Invalid PlatformAddress: not valid bech32m or hex: {}",
                e
            ))
        })?;
        // The bytes of one address and nothing more; reject over-length input that bincode
        // would silently truncate (see the Uint8Array branch in `TryFrom<JsValue>`).
        PlatformAddress::from_bytes_exact(&bytes)
            .map(PlatformAddressWasm)
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))
    }
}

struct PlatformAddressWasmVisitor;

impl<'de> Visitor<'de> for PlatformAddressWasmVisitor {
    type Value = PlatformAddressWasm;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("PlatformAddress or compatible representation")
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        PlatformAddressWasm::try_from(value).map_err(|err| E::custom(err.to_string()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        self.visit_str(&value)
    }

    fn visit_bytes<E>(self, value: &[u8]) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        // Exact length, as every public entry point (see the Uint8Array branch in
        // `TryFrom<JsValue>` for the consensus rationale): bincode decode tolerates trailing
        // bytes, so over-length input would be silently truncated without this.
        PlatformAddress::from_bytes_exact(value)
            .map(PlatformAddressWasm)
            .map_err(|e| E::custom(e.to_string()))
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: de::SeqAccess<'de>,
    {
        let mut bytes: Vec<u8> = Vec::new();
        while let Some(byte) = seq.next_element::<u8>()? {
            bytes.push(byte);
        }
        // Exact length, as `visit_bytes` above.
        PlatformAddress::from_bytes_exact(&bytes)
            .map(PlatformAddressWasm)
            .map_err(|e| A::Error::custom(e.to_string()))
    }

    fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let value = JsonValue::deserialize(de::value::MapAccessDeserializer::new(map))
            .map_err(M::Error::custom)?;
        let js_value = serde_wasm_bindgen::to_value(&value).map_err(M::Error::custom)?;
        PlatformAddressWasm::try_from(&js_value).map_err(|err| M::Error::custom(err.to_string()))
    }
}

impl<'de> Deserialize<'de> for PlatformAddressWasm {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(PlatformAddressWasmVisitor)
    }
}

impl Serialize for PlatformAddressWasm {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if serializer.is_human_readable() {
            // JSON, TOML, etc. - use hex string
            serializer.serialize_str(&hex::encode(self.0.to_bytes()))
        } else {
            // Binary formats (bincode, MessagePack, etc.) - use raw bytes
            serializer.serialize_bytes(&self.0.to_bytes())
        }
    }
}

#[wasm_bindgen(js_class = PlatformAddress)]
impl PlatformAddressWasm {
    /// Creates a new PlatformAddress from various input types.
    ///
    /// Accepts:
    /// - A bech32m string (e.g., "dash1..." or "tdash1...")
    /// - A Uint8Array (type byte + hash: 21 bytes for P2PKH and P2SH, 33 for P2PQKH and P2PQSH)
    /// - An existing PlatformAddress object
    #[wasm_bindgen(constructor)]
    pub fn constructor(address: PlatformAddressLikeJs) -> WasmDppResult<PlatformAddressWasm> {
        address.try_into()
    }

    /// Returns the bech32m-encoded address string for the specified network.
    #[wasm_bindgen(js_name = "toBech32m")]
    pub fn to_bech32m(&self, network: NetworkLikeJs) -> WasmDppResult<String> {
        let net: Network = network.try_into()?;
        Ok(self.0.to_bech32m_string(net))
    }

    /// Returns the raw bytes of the address: the type byte and the hash, 21 bytes for a
    /// P2PKH or a P2SH address and 33 for a P2PQKH or a P2PQSH address.
    #[wasm_bindgen(js_name = "toBytes")]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.to_bytes()
    }

    /// Returns the hex-encoded address bytes.
    #[wasm_bindgen(js_name = "toHex")]
    pub fn to_hex(&self) -> String {
        hex::encode(self.0.to_bytes())
    }

    /// Returns the address type: "P2PKH", "P2SH", "P2PQKH" or "P2PQSH".
    #[wasm_bindgen(js_name = "addressType", getter)]
    pub fn address_type(&self) -> String {
        self.0.type_name().to_string()
    }

    /// Returns true if this is a P2PKH address.
    #[wasm_bindgen(js_name = "isP2pkh", getter)]
    pub fn is_p2pkh(&self) -> bool {
        self.0.is_p2pkh()
    }

    /// Returns true if this is a P2SH address.
    #[wasm_bindgen(js_name = "isP2sh", getter)]
    pub fn is_p2sh(&self) -> bool {
        self.0.is_p2sh()
    }

    /// Returns true if this is a P2PQKH address (protocol version 16): the hash of a
    /// post-quantum public key.
    #[wasm_bindgen(js_name = "isP2pqkh", getter)]
    pub fn is_p2pqkh(&self) -> bool {
        self.0.is_p2pqkh()
    }

    /// Returns true if this is a P2PQSH address (protocol version 16): the hash of a
    /// threshold and a set of keys.
    #[wasm_bindgen(js_name = "isP2pqsh", getter)]
    pub fn is_p2pqsh(&self) -> bool {
        self.0.is_p2pqsh()
    }

    /// Returns the hash portion of the address: 20 bytes for a P2PKH or a P2SH address and
    /// 32 for a P2PQKH or a P2PQSH address.
    #[wasm_bindgen(js_name = "hash")]
    pub fn hash(&self) -> Vec<u8> {
        self.0.hash().to_vec()
    }

    /// Returns the hash as a hex string.
    #[wasm_bindgen(js_name = "hashToHex")]
    pub fn hash_to_hex(&self) -> String {
        hex::encode(self.0.hash())
    }

    /// Creates a PlatformAddress from a bech32m-encoded string.
    ///
    /// Accepts addresses with either mainnet ("dash") or testnet ("tdash") HRP.
    #[wasm_bindgen(js_name = "fromBech32m")]
    pub fn from_bech32m(address: &str) -> WasmDppResult<PlatformAddressWasm> {
        PlatformAddress::from_bech32m_string(address)
            .map(PlatformAddressWasm)
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))
    }

    /// Creates a PlatformAddress from raw bytes: the type byte and the hash, 21 bytes for a
    /// P2PKH or a P2SH address and 33 for a P2PQKH or a P2PQSH address.
    #[wasm_bindgen(js_name = "fromBytes")]
    pub fn from_bytes(bytes: Vec<u8>) -> WasmDppResult<PlatformAddressWasm> {
        // The bytes of one address and nothing more; reject over-length input that bincode
        // would silently truncate. Since surplus_output is part of the signed transition body, a
        // truncated address would route funds to a different destination than submitted (see the
        // TryFrom impls / the C FFI).
        PlatformAddress::from_bytes_exact(&bytes)
            .map(PlatformAddressWasm)
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))
    }

    /// Creates a PlatformAddress from a hex-encoded string.
    #[wasm_bindgen(js_name = "fromHex")]
    pub fn from_hex(
        #[wasm_bindgen(js_name = "hexString")] hex_string: &str,
    ) -> WasmDppResult<PlatformAddressWasm> {
        let bytes = hex::decode(hex_string)
            .map_err(|e| WasmDppError::invalid_argument(format!("Invalid hex: {}", e)))?;
        // The bytes of one address and nothing more (same truncated-surplus_output signing
        // hazard as fromBytes).
        PlatformAddress::from_bytes_exact(&bytes)
            .map(PlatformAddressWasm)
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))
    }

    /// Creates a P2PKH address from a 20-byte public key hash.
    #[wasm_bindgen(js_name = "fromP2pkhHash")]
    pub fn from_p2pkh_hash(hash: Vec<u8>) -> WasmDppResult<PlatformAddressWasm> {
        if hash.len() != 20 {
            return Err(WasmDppError::invalid_argument(format!(
                "P2PKH hash must be 20 bytes, got {}",
                hash.len()
            )));
        }
        let mut arr = [0u8; 20];
        arr.copy_from_slice(&hash);
        Ok(PlatformAddressWasm(PlatformAddress::P2pkh(arr)))
    }

    /// Creates a P2SH address from a 20-byte script hash.
    #[wasm_bindgen(js_name = "fromP2shHash")]
    pub fn from_p2sh_hash(hash: Vec<u8>) -> WasmDppResult<PlatformAddressWasm> {
        if hash.len() != 20 {
            return Err(WasmDppError::invalid_argument(format!(
                "P2SH hash must be 20 bytes, got {}",
                hash.len()
            )));
        }
        let mut arr = [0u8; 20];
        arr.copy_from_slice(&hash);
        Ok(PlatformAddressWasm(PlatformAddress::P2sh(arr)))
    }

    /// Creates a P2PQKH address (protocol version 16) from a post-quantum public key: the
    /// address is the hash of the key type and the key.
    ///
    /// A key that is not well formed is refused, as nothing could be spent from its address:
    /// the last 49 bytes of an ML_DSA_65_ECDSA_P384 key must be a compressed P-384 point.
    ///
    /// @param keyType - The type of the key: ML_DSA_65, SLH_DSA_SHA2_128S or
    /// ML_DSA_65_ECDSA_P384
    /// @param publicKey - The encoded public key
    #[wasm_bindgen(js_name = "fromP2pqkhPublicKey")]
    pub fn from_p2pqkh_public_key(
        #[wasm_bindgen(js_name = "keyType")] key_type: KeyTypeLikeJs,
        #[wasm_bindgen(js_name = "publicKey")] public_key: Vec<u8>,
    ) -> WasmDppResult<PlatformAddressWasm> {
        let public_key = AddressPublicKey::new(key_type.try_into()?, public_key)
            .map_err(|e| WasmDppError::invalid_argument(e.to_string()))?;
        Ok(PlatformAddressWasm(public_key.address()))
    }
}

impl PlatformAddressWasm {
    /// Returns the inner PlatformAddress.
    pub fn inner(&self) -> &PlatformAddress {
        &self.0
    }

    /// Consumes self and returns the inner PlatformAddress.
    pub fn into_inner(self) -> PlatformAddress {
        self.0
    }
}

impl_wasm_type_info!(PlatformAddressWasm, PlatformAddress);
