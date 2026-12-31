use crate::enums::keys::key_type::{KeyTypeLikeJs, KeyTypeWasm};
use crate::error::{WasmDppError, WasmDppResult};
use crate::impl_try_from_js_value;
use crate::impl_wasm_conversions_inner;
use crate::impl_wasm_type_info;
use crate::utils::{IntoWasm, try_from_options_with, try_to_array};
use dpp::address_funds::AddressWitness;
use dpp::platform_value::BinaryData;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(typescript_custom_section)]
const ADDRESS_WITNESS_TS_TYPES: &str = r#"
/**
 * Address witness for P2PKH spending in Object form.
 */
export interface AddressWitnessP2pkhObject {
    $type: "p2pkh";
    signature: Uint8Array;
}

/**
 * Address witness for P2SH spending in Object form.
 */
export interface AddressWitnessP2shObject {
    $type: "p2sh";
    signatures: Uint8Array[];
    redeemScript: Uint8Array;
}

/**
 * Address witness for P2PQKH spending that carries the public key, in Object form.
 */
export interface AddressWitnessP2pqkhObject {
    $type: "p2pqkh";
    keyType: number;
    publicKey: Uint8Array;
    signature: Uint8Array;
    storePublicKey: boolean;
}

/**
 * Address witness for P2PQKH spending with the public key stored for the address, in
 * Object form.
 */
export interface AddressWitnessP2pqkhStoredKeyObject {
    $type: "p2pqkhStoredKey";
    keyType: number;
    signature: Uint8Array;
}

/**
 * One key of the set of a P2PQSH witness in Object form: a key that does not sign gives the
 * hash of its public key, a key that signs gives its public key and its signature.
 */
export type P2pqshKeyWitnessObject =
    | { $type: "hash"; keyType: number; keyHash: Uint8Array }
    | { $type: "signature"; keyType: number; publicKey: Uint8Array; signature: Uint8Array };

/**
 * Address witness for P2PQSH spending in Object form: the threshold and every key of the set.
 */
export interface AddressWitnessP2pqshObject {
    $type: "p2pqsh";
    threshold: number;
    keys: P2pqshKeyWitnessObject[];
}

/**
 * Address witness (P2PKH, P2SH, P2PQKH or P2PQSH) in Object form.
 */
export type AddressWitnessObject =
    | AddressWitnessP2pkhObject
    | AddressWitnessP2shObject
    | AddressWitnessP2pqkhObject
    | AddressWitnessP2pqkhStoredKeyObject
    | AddressWitnessP2pqshObject;

/**
 * Address witness for P2PKH spending in JSON form.
 */
export interface AddressWitnessP2pkhJSON {
    $type: "p2pkh";
    signature: string;
}

/**
 * Address witness for P2SH spending in JSON form.
 */
export interface AddressWitnessP2shJSON {
    $type: "p2sh";
    signatures: string[];
    redeemScript: string;
}

/**
 * Address witness for P2PQKH spending that carries the public key, in JSON form.
 */
export interface AddressWitnessP2pqkhJSON {
    $type: "p2pqkh";
    keyType: number;
    publicKey: string;
    signature: string;
    storePublicKey: boolean;
}

/**
 * Address witness for P2PQKH spending with the public key stored for the address, in
 * JSON form.
 */
export interface AddressWitnessP2pqkhStoredKeyJSON {
    $type: "p2pqkhStoredKey";
    keyType: number;
    signature: string;
}

/**
 * One key of the set of a P2PQSH witness in JSON form.
 */
export type P2pqshKeyWitnessJSON =
    | { $type: "hash"; keyType: number; keyHash: string }
    | { $type: "signature"; keyType: number; publicKey: string; signature: string };

/**
 * Address witness for P2PQSH spending in JSON form.
 */
export interface AddressWitnessP2pqshJSON {
    $type: "p2pqsh";
    threshold: number;
    keys: P2pqshKeyWitnessJSON[];
}

/**
 * Address witness (P2PKH, P2SH, P2PQKH or P2PQSH) in JSON form.
 */
export type AddressWitnessJSON =
    | AddressWitnessP2pkhJSON
    | AddressWitnessP2shJSON
    | AddressWitnessP2pqkhJSON
    | AddressWitnessP2pqkhStoredKeyJSON
    | AddressWitnessP2pqshJSON;
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "AddressWitnessObject")]
    pub type AddressWitnessObjectJs;

    #[wasm_bindgen(typescript_type = "AddressWitnessJSON")]
    pub type AddressWitnessJSONJs;
}

/// The input witness data required to spend from a PlatformAddress.
///
/// Captures the different spending patterns for P2PKH (recoverable signature only),
/// P2SH (signatures + redeem script), P2PQKH (a post-quantum signature, with the
/// public key or with the key stored for the address) and P2PQSH (the key set and the
/// signatures of `threshold` of its keys) addresses.
///
/// A P2PQSH witness is built from its Object or JSON form (`fromObject`, `fromJSON`), out of
/// signatures the caller already has: nothing in this SDK signs for a P2PQSH address.
#[wasm_bindgen(js_name = "AddressWitness")]
#[derive(Clone, Debug)]
pub struct AddressWitnessWasm(AddressWitness);

impl From<AddressWitness> for AddressWitnessWasm {
    fn from(w: AddressWitness) -> Self {
        Self(w)
    }
}

impl From<AddressWitnessWasm> for AddressWitness {
    fn from(w: AddressWitnessWasm) -> Self {
        w.0
    }
}

#[wasm_bindgen(js_class = AddressWitness)]
impl AddressWitnessWasm {
    /// Creates a P2PKH witness from a recoverable ECDSA signature (typically 65 bytes
    /// including the recovery byte prefix).
    #[wasm_bindgen(js_name = "p2pkh")]
    pub fn p2pkh(signature: Vec<u8>) -> AddressWitnessWasm {
        AddressWitnessWasm(AddressWitness::P2pkh {
            signature: BinaryData::new(signature),
        })
    }

    /// Creates a P2SH witness from a list of signatures and the redeem script.
    ///
    /// For a 2-of-3 multisig signed by the first and third keys, `signatures` would be
    /// `[sig1, sig3]`, the 65-byte compact signatures in the order of their keys, and
    /// `redeemScript` would be `OP_2 <pub1> <pub2> <pub3> OP_3 OP_CHECKMULTISIG`. From
    /// protocol version 16 the witness carries exactly the threshold number of signatures
    /// and no `OP_0` placeholder; earlier versions skip empty and `[0x00]` entries.
    ///
    /// Each entry in `signatures` must be a `Uint8Array`. The signature count is
    /// validated by DPP (`MAX_P2SH_SIGNATURES = 17`) on serialization; this
    /// constructor does not duplicate that check.
    #[wasm_bindgen(js_name = "p2sh")]
    pub fn p2sh(
        #[wasm_bindgen(unchecked_param_type = "Uint8Array[]")] signatures: js_sys::Array,
        #[wasm_bindgen(js_name = "redeemScript")] redeem_script: Vec<u8>,
    ) -> WasmDppResult<AddressWitnessWasm> {
        let len = signatures.length() as usize;
        let mut converted = Vec::with_capacity(len);
        for (i, value) in signatures.iter().enumerate() {
            let bytes: js_sys::Uint8Array = value.dyn_into().map_err(|_| {
                WasmDppError::invalid_argument(format!(
                    "p2sh signatures[{}] must be a Uint8Array",
                    i
                ))
            })?;
            converted.push(BinaryData::new(bytes.to_vec()));
        }
        Ok(AddressWitnessWasm(AddressWitness::P2sh {
            signatures: converted,
            redeem_script: BinaryData::new(redeem_script),
        }))
    }

    /// Creates a P2PQKH witness that carries the public key (protocol version 16).
    ///
    /// The signature is made over the transition's signable bytes under the context string of
    /// the witness's form, which `storePublicKey` is part of. This constructor checks nothing:
    /// the key type, the sizes and the signature are DPP's to verify.
    ///
    /// @param keyType - The type of the key: ML_DSA_65, SLH_DSA_SHA2_128S or
    /// ML_DSA_65_ECDSA_P384
    /// @param publicKey - The encoded public key the address is the hash of
    /// @param signature - The signature
    /// @param storePublicKey - Asks that the key be stored for the address, so that later
    /// witnesses can leave it out
    #[wasm_bindgen(js_name = "p2pqkh")]
    pub fn p2pqkh(
        #[wasm_bindgen(js_name = "keyType")] key_type: KeyTypeLikeJs,
        #[wasm_bindgen(js_name = "publicKey")] public_key: Vec<u8>,
        signature: Vec<u8>,
        #[wasm_bindgen(js_name = "storePublicKey")] store_public_key: bool,
    ) -> WasmDppResult<AddressWitnessWasm> {
        Ok(AddressWitnessWasm(AddressWitness::P2pqkh {
            key_type: key_type.try_into()?,
            public_key: BinaryData::new(public_key),
            signature: BinaryData::new(signature),
            store_public_key,
        }))
    }

    /// Creates a P2PQKH witness that leaves the public key out (protocol version 16). It is
    /// valid only when the public key is stored for the address.
    ///
    /// @param keyType - The type of the stored key
    /// @param signature - The signature
    #[wasm_bindgen(js_name = "p2pqkhStoredKey")]
    pub fn p2pqkh_stored_key(
        #[wasm_bindgen(js_name = "keyType")] key_type: KeyTypeLikeJs,
        signature: Vec<u8>,
    ) -> WasmDppResult<AddressWitnessWasm> {
        Ok(AddressWitnessWasm(AddressWitness::P2pqkhStoredKey {
            key_type: key_type.try_into()?,
            signature: BinaryData::new(signature),
        }))
    }

    /// Returns the witness kind: "p2pkh", "p2sh", "p2pqkh", "p2pqkhStoredKey" or "p2pqsh".
    #[wasm_bindgen(getter)]
    pub fn kind(&self) -> String {
        match self.0 {
            AddressWitness::P2pkh { .. } => "p2pkh".to_string(),
            AddressWitness::P2sh { .. } => "p2sh".to_string(),
            AddressWitness::P2pqkh { .. } => "p2pqkh".to_string(),
            AddressWitness::P2pqkhStoredKey { .. } => "p2pqkhStoredKey".to_string(),
            AddressWitness::P2pqsh { .. } => "p2pqsh".to_string(),
        }
    }

    /// Returns true if this is a witness of a P2PQSH address.
    #[wasm_bindgen(js_name = "isP2pqsh", getter)]
    pub fn is_p2pqsh(&self) -> bool {
        self.0.is_p2pqsh()
    }

    /// Returns the threshold of a P2PQSH witness, the number of keys of its set that sign,
    /// or `null` for every other witness.
    #[wasm_bindgen(getter)]
    pub fn threshold(&self) -> Option<u8> {
        match &self.0 {
            AddressWitness::P2pqsh { threshold, .. } => Some(*threshold),
            AddressWitness::P2pkh { .. }
            | AddressWitness::P2sh { .. }
            | AddressWitness::P2pqkh { .. }
            | AddressWitness::P2pqkhStoredKey { .. } => None,
        }
    }

    /// Returns true if this is a witness of a P2PQKH address, in either form.
    #[wasm_bindgen(js_name = "isP2pqkh", getter)]
    pub fn is_p2pqkh(&self) -> bool {
        self.0.is_p2pqkh()
    }

    /// Returns the key type a P2PQKH witness names, or `null` for P2PKH and P2SH.
    #[wasm_bindgen(js_name = "keyType", getter)]
    pub fn key_type(&self) -> Option<KeyTypeWasm> {
        self.0.p2pqkh_key_type().map(KeyTypeWasm::from)
    }

    /// Returns the public key a P2PQKH witness carries, or `null` for a witness that
    /// carries none.
    #[wasm_bindgen(js_name = "publicKey", getter)]
    pub fn public_key(&self) -> Option<Vec<u8>> {
        match &self.0 {
            AddressWitness::P2pqkh { public_key, .. } => Some(public_key.to_vec()),
            AddressWitness::P2pkh { .. }
            | AddressWitness::P2sh { .. }
            | AddressWitness::P2pqkhStoredKey { .. }
            | AddressWitness::P2pqsh { .. } => None,
        }
    }

    /// Returns whether a P2PQKH witness asks for its public key to be stored, or `null` for
    /// a witness that carries no public key.
    #[wasm_bindgen(js_name = "storePublicKey", getter)]
    pub fn store_public_key(&self) -> Option<bool> {
        match &self.0 {
            AddressWitness::P2pqkh {
                store_public_key, ..
            } => Some(*store_public_key),
            AddressWitness::P2pkh { .. }
            | AddressWitness::P2sh { .. }
            | AddressWitness::P2pqkhStoredKey { .. }
            | AddressWitness::P2pqsh { .. } => None,
        }
    }

    /// Returns true if this is a P2PKH witness.
    #[wasm_bindgen(js_name = "isP2pkh", getter)]
    pub fn is_p2pkh(&self) -> bool {
        self.0.is_p2pkh()
    }

    /// Returns true if this is a P2SH witness.
    #[wasm_bindgen(js_name = "isP2sh", getter)]
    pub fn is_p2sh(&self) -> bool {
        self.0.is_p2sh()
    }

    /// Returns the signature bytes for a P2PKH or a P2PQKH witness, or `null` for P2SH and
    /// P2PQSH, which hold more than one.
    #[wasm_bindgen(getter)]
    pub fn signature(&self) -> Option<Vec<u8>> {
        match &self.0 {
            AddressWitness::P2pkh { signature }
            | AddressWitness::P2pqkh { signature, .. }
            | AddressWitness::P2pqkhStoredKey { signature, .. } => Some(signature.to_vec()),
            AddressWitness::P2sh { .. } | AddressWitness::P2pqsh { .. } => None,
        }
    }

    /// Returns the signatures for a P2SH witness, or `null` for every other witness.
    #[wasm_bindgen(getter)]
    pub fn signatures(&self) -> Option<Vec<js_sys::Uint8Array>> {
        match &self.0 {
            AddressWitness::P2sh { signatures, .. } => Some(
                signatures
                    .iter()
                    .map(|sig| js_sys::Uint8Array::from(sig.as_slice()))
                    .collect(),
            ),
            AddressWitness::P2pkh { .. }
            | AddressWitness::P2pqkh { .. }
            | AddressWitness::P2pqkhStoredKey { .. }
            | AddressWitness::P2pqsh { .. } => None,
        }
    }

    /// Returns the redeem script for a P2SH witness, or `null` for every other witness.
    #[wasm_bindgen(js_name = "redeemScript", getter)]
    pub fn redeem_script(&self) -> Option<Vec<u8>> {
        self.0.redeem_script().map(|s| s.to_vec())
    }
}

impl_try_from_js_value!(AddressWitnessWasm, "AddressWitness");
impl_wasm_type_info!(AddressWitnessWasm, AddressWitness);

impl_wasm_conversions_inner!(
    AddressWitnessWasm,
    AddressWitness,
    AddressWitness,
    AddressWitnessObjectJs,
    AddressWitnessJSONJs
);

/// Extract a `Vec<AddressWitnessWasm>` from a JS options object property.
///
/// Reads the named property as a JS array, then extracts each element as an
/// `AddressWitness` wasm-bindgen object via its internal pointer.
pub fn input_witnesses_from_js_options(
    options: &JsValue,
    field_name: &str,
) -> WasmDppResult<Vec<AddressWitnessWasm>> {
    let array = try_from_options_with(options, field_name, |v| try_to_array(v, field_name))?;
    array
        .iter()
        .enumerate()
        .map(|(i, item)| {
            item.to_wasm::<AddressWitnessWasm>("AddressWitness")
                .map(|r| (*r).clone())
                .map_err(|_| {
                    WasmDppError::invalid_argument(format!(
                        "{}[{}] is not an AddressWitness",
                        field_name, i
                    ))
                })
        })
        .collect()
}
