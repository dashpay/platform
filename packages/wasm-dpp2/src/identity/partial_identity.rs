use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::identity::public_key::IdentityPublicKeyWasm;
use crate::impl_wasm_type_info;
use crate::serialization;
use crate::utils::{
    JsValueExt, try_from_options, try_from_options_optional_with, try_from_options_with,
    try_to_array, try_to_object, try_to_u32, try_to_u64,
};
use crate::version::PlatformVersionLikeJs;
use dpp::fee::Credits;
use dpp::identity::{IdentityPublicKey, KeyID, PartialIdentity};
use dpp::platform_value::Value;
use dpp::prelude::Revision;
use dpp::serialization::ValueConvertible;
use dpp::version::PlatformVersion;
use js_sys::{Array, Object, Reflect};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;

#[wasm_bindgen(typescript_custom_section)]
const PARTIAL_IDENTITY_OPTIONS_TS: &str = r#"
export interface PartialIdentityOptions {
    id: IdentifierLike;
    loadedPublicKeys: Record<number, IdentityPublicKey>;
    balance?: bigint;
    revision?: bigint;
    notFoundPublicKeys?: number[];
}

/**
 * PartialIdentity serialized as a plain object.
 */
export interface PartialIdentityObject {
    id: Uint8Array;
    loadedPublicKeys: Record<string, IdentityPublicKeyObject>;
    balance?: bigint;
    revision?: bigint;
    notFoundPublicKeys: number[];
}

/**
 * PartialIdentity serialized as JSON.
 * Note: JSON uses null for missing optional fields (JSON standard).
 */
export interface PartialIdentityJSON {
    id: string;
    loadedPublicKeys: Record<string, IdentityPublicKeyJSON>;
    balance: number | string | null;
    revision: number | string | null;
    notFoundPublicKeys: number[];
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "PartialIdentityOptions")]
    pub type PartialIdentityOptionsJs;

    #[wasm_bindgen(typescript_type = "PartialIdentityObject")]
    pub type PartialIdentityObjectJs;

    #[wasm_bindgen(typescript_type = "PartialIdentityJSON")]
    pub type PartialIdentityJSONJs;
}

#[derive(Clone, serde::Serialize)]
#[serde(transparent)]
#[wasm_bindgen(js_name = "PartialIdentity")]
pub struct PartialIdentityWasm(PartialIdentity);

impl<'de> Deserialize<'de> for PartialIdentityWasm {
    /// As the dpp type reads it, except that on the object path (not human-readable) the ids
    /// of `loadedPublicKeys` are read back from text. `toObject` writes them as text, as every
    /// key of a JavaScript object is, and that path reads a key id only as an integer, so a
    /// wrapper holding a partial identity with a loaded key could not be read back from its
    /// own `toObject()`.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            return PartialIdentity::deserialize(deserializer).map(Self);
        }
        let mut value = Value::deserialize(deserializer)?;
        if let Value::Map(fields) = &mut value {
            for (name, field) in fields.iter_mut() {
                let (Some("loadedPublicKeys"), Value::Map(keys)) = (name.as_text(), field) else {
                    continue;
                };
                for (key, _) in keys.iter_mut() {
                    if let Some(key_id) = key.as_text().and_then(|text| text.parse::<KeyID>().ok())
                    {
                        *key = Value::U32(key_id);
                    }
                }
            }
        }
        dpp::platform_value::from_value(value)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

impl From<PartialIdentity> for PartialIdentityWasm {
    fn from(value: PartialIdentity) -> Self {
        Self(value)
    }
}

#[wasm_bindgen(js_class = PartialIdentity)]
impl PartialIdentityWasm {
    #[wasm_bindgen(constructor)]
    pub fn constructor(options: PartialIdentityOptionsJs) -> WasmDppResult<Self> {
        let id: IdentifierWasm = try_from_options(&options, "id")?;

        let loaded_public_keys = try_from_options_with(&options, "loadedPublicKeys", |v| {
            value_to_loaded_public_keys(v)
        })?;

        let balance: Option<Credits> =
            try_from_options_optional_with(&options, "balance", |v| try_to_u64(v, "balance"))?;

        let revision: Option<Revision> =
            try_from_options_optional_with(&options, "revision", |v| try_to_u64(v, "revision"))?;

        let not_found_public_keys: Option<Array> =
            try_from_options_optional_with(&options, "notFoundPublicKeys", |v| {
                try_to_array(v, "notFoundPublicKeys")
            })?;
        let not_found_keys: BTreeSet<KeyID> = option_array_to_not_found(not_found_public_keys)?;

        Ok(PartialIdentityWasm(PartialIdentity {
            id: id.into(),
            loaded_public_keys,
            balance,
            revision,
            not_found_public_keys: not_found_keys,
        }))
    }

    #[wasm_bindgen(getter = "id")]
    pub fn id(&self) -> IdentifierWasm {
        self.0.id.into()
    }

    #[wasm_bindgen(getter = "loadedPublicKeys")]
    pub fn loaded_public_keys(&self) -> WasmDppResult<Object> {
        let obj = Object::new();

        for (k, v) in self.0.loaded_public_keys.clone() {
            Reflect::set(
                &obj,
                &k.to_string().into(),
                &IdentityPublicKeyWasm::from(v).into(),
            )
            .map_err(|err| {
                let message = err.error_message();
                WasmDppError::generic(format!(
                    "failed to write loaded public key '{}' into JS object: {}",
                    k, message
                ))
            })?;
        }

        Ok(obj)
    }

    #[wasm_bindgen(getter = "balance")]
    pub fn balance(&self) -> Option<Credits> {
        self.0.balance
    }

    #[wasm_bindgen(getter = "revision")]
    pub fn revision(&self) -> Option<Revision> {
        self.0.revision
    }

    #[wasm_bindgen(getter = "notFoundPublicKeys")]
    pub fn not_found_public_keys(&self) -> Array {
        let arr = Array::new();

        for v in self.0.not_found_public_keys.clone() {
            arr.push(&v.into());
        }

        arr
    }

    #[wasm_bindgen(setter = "id")]
    pub fn set_id(&mut self, id: IdentifierLikeJs) -> WasmDppResult<()> {
        self.0.id = id.try_into()?;
        Ok(())
    }

    #[wasm_bindgen(setter = "loadedPublicKeys")]
    pub fn set_loaded_public_keys(
        &mut self,
        #[wasm_bindgen(unchecked_param_type = "Record<number, IdentityPublicKey>")]
        loaded_public_keys: &JsValue,
    ) -> WasmDppResult<()> {
        self.0.loaded_public_keys = value_to_loaded_public_keys(loaded_public_keys)?;

        Ok(())
    }

    #[wasm_bindgen(setter = "balance")]
    pub fn set_balance(&mut self, balance: Option<Credits>) {
        self.0.balance = balance;
    }

    #[wasm_bindgen(setter = "revision")]
    pub fn set_revision(&mut self, revision: Option<Revision>) {
        self.0.revision = revision;
    }

    #[wasm_bindgen(setter = "notFoundPublicKeys")]
    pub fn set_not_found_public_keys(&mut self, keys: Option<Array>) -> WasmDppResult<()> {
        self.0.not_found_public_keys = option_array_to_not_found(keys)?;

        Ok(())
    }

    #[wasm_bindgen(js_name = "toJSON")]
    pub fn to_json(&self) -> WasmDppResult<PartialIdentityJSONJs> {
        // Route through the canonical ValueConvertible to preserve typed
        // map keys / bytes through the platform_value tree, then convert
        // to a JS-friendly JSON value (Identifier -> base58, bytes -> base64).
        let value = self
            .0
            .to_object()
            .map_err(|e| WasmDppError::serialization(format!("toJSON: {}", e)))?;
        let js_value = serialization::platform_value_to_json(&value)?;
        Ok(js_value.into())
    }

    #[wasm_bindgen(js_name = "toObject")]
    pub fn to_object(&self) -> WasmDppResult<PartialIdentityObjectJs> {
        // Route through the canonical ValueConvertible. Bytes stay as
        // Uint8Array, u64 as BigInt at the JS boundary.
        let value = self
            .0
            .to_object()
            .map_err(|e| WasmDppError::serialization(format!("toObject: {}", e)))?;
        let js_value = serialization::platform_value_to_object(&value)?;
        Ok(js_value.into())
    }

    // KEEP-AS-MANUAL: the `from*` pair reconstructs field-by-field instead of
    // delegating to canonical `ValueConvertible::from_object` because it
    // accepts lenient JS input shapes (`id` as Uint8Array | base58 string |
    // Identifier instance; `balance`/`revision` as BigInt | number | string;
    // optional fields omitted rather than null). The only structured leaf
    // (`IdentityPublicKey`) DOES go through the canonical traits below. The
    // `platform_version` arg is API-consistency only (see IdentityPublicKey's
    // own docs) — not load-bearing for dispatch.
    #[wasm_bindgen(js_name = "fromObject")]
    pub fn from_object(
        obj: PartialIdentityObjectJs,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<PartialIdentityWasm> {
        let platform_version: PlatformVersion = platform_version.try_into()?;
        let obj: JsValue = obj.into();

        // id - can be Uint8Array or Identifier
        let id: IdentifierWasm = try_from_options(&obj, "id")?;

        // loadedPublicKeys - values are plain objects
        let loaded_public_keys = try_from_options_with(&obj, "loadedPublicKeys", |v| {
            value_to_loaded_public_keys_from_object(v, &platform_version)
        })?;

        // balance - can be BigInt, number, or undefined
        let balance: Option<Credits> =
            try_from_options_optional_with(&obj, "balance", |v| try_to_u64(v, "balance"))?;

        // revision - can be BigInt, number, or undefined
        let revision: Option<Revision> =
            try_from_options_optional_with(&obj, "revision", |v| try_to_u64(v, "revision"))?;

        // notFoundPublicKeys
        let not_found_public_keys: Option<Array> =
            try_from_options_optional_with(&obj, "notFoundPublicKeys", |v| {
                try_to_array(v, "notFoundPublicKeys")
            })?;
        let not_found_keys: BTreeSet<KeyID> = option_array_to_not_found(not_found_public_keys)?;

        Ok(PartialIdentityWasm(PartialIdentity {
            id: id.into(),
            loaded_public_keys,
            balance,
            revision,
            not_found_public_keys: not_found_keys,
        }))
    }

    #[wasm_bindgen(js_name = "fromJSON")]
    pub fn from_json(
        json: PartialIdentityJSONJs,
        platform_version: PlatformVersionLikeJs,
    ) -> WasmDppResult<PartialIdentityWasm> {
        let platform_version: PlatformVersion = platform_version.try_into()?;
        let json: JsValue = json.into();

        // id - base58 string
        let id: IdentifierWasm = try_from_options(&json, "id")?;

        // loadedPublicKeys - values are JSON objects
        let loaded_public_keys = try_from_options_with(&json, "loadedPublicKeys", |v| {
            value_to_loaded_public_keys_from_json(v, &platform_version)
        })?;

        // balance - can be BigInt, number, or string (JSON doesn't support BigInt natively)
        let balance: Option<Credits> =
            try_from_options_optional_with(&json, "balance", |v| try_to_u64(v, "balance"))?;

        // revision - can be BigInt, number, or string (JSON doesn't support BigInt natively)
        let revision: Option<Revision> =
            try_from_options_optional_with(&json, "revision", |v| try_to_u64(v, "revision"))?;

        // notFoundPublicKeys
        let not_found_public_keys: Option<Array> =
            try_from_options_optional_with(&json, "notFoundPublicKeys", |v| {
                try_to_array(v, "notFoundPublicKeys")
            })?;
        let not_found_keys: BTreeSet<KeyID> = option_array_to_not_found(not_found_public_keys)?;

        Ok(PartialIdentityWasm(PartialIdentity {
            id: id.into(),
            loaded_public_keys,
            balance,
            revision,
            not_found_public_keys: not_found_keys,
        }))
    }
}

impl_wasm_type_info!(PartialIdentityWasm, PartialIdentity);

pub fn value_to_loaded_public_keys(
    loaded_public_keys: &JsValue,
) -> WasmDppResult<BTreeMap<KeyID, IdentityPublicKey>> {
    let mut map = BTreeMap::new();

    let pub_keys_object = try_to_object(loaded_public_keys.clone(), "loadedPublicKeys")?;
    let keys = Object::keys(&pub_keys_object);

    for key in keys.iter() {
        // Object.keys() returns strings, try_to_u32 handles string parsing
        let key_id = KeyID::from(try_to_u32(&key, "key identifier")?);

        let public_key: IdentityPublicKeyWasm =
            try_from_options(&pub_keys_object.clone().into(), &key_id.to_string())?;

        map.insert(key_id, public_key.into());
    }

    Ok(map)
}

pub fn option_array_to_not_found(
    not_found_public_keys: Option<Array>,
) -> WasmDppResult<BTreeSet<KeyID>> {
    match not_found_public_keys {
        None => Ok(BTreeSet::new()),
        Some(keys) => {
            let keys_iter: Vec<KeyID> = keys
                .to_vec()
                .iter()
                .map(|key| {
                    let key_val = key.as_f64().ok_or_else(|| {
                        WasmDppError::invalid_argument("Key id must be a numeric value")
                    })?;

                    if key_val > u32::MAX as f64 {
                        return Err(WasmDppError::invalid_argument(format!(
                            "Key id '{:?}' exceeds the maximum limit for u32.",
                            key.as_string()
                        )));
                    }

                    Ok(key_val as KeyID)
                })
                .collect::<WasmDppResult<Vec<KeyID>>>()?;

            Ok(keys_iter.into_iter().collect())
        }
    }
}

/// Parse loaded public keys from an object (where values are plain objects from toObject)
pub fn value_to_loaded_public_keys_from_object(
    loaded_public_keys: &JsValue,
    _platform_version: &PlatformVersion,
) -> WasmDppResult<BTreeMap<KeyID, IdentityPublicKey>> {
    let mut map = BTreeMap::new();
    let pub_keys_object = try_to_object(loaded_public_keys.clone(), "loadedPublicKeys")?;
    let keys = Object::keys(&pub_keys_object);

    for key in keys.iter() {
        let key_str = key
            .as_string()
            .ok_or_else(|| WasmDppError::invalid_argument("Key identifier must be a string"))?;
        let key_val: f64 = key_str.parse().map_err(|_| {
            WasmDppError::invalid_argument(format!("Key identifier '{}' must be numeric", key_str))
        })?;

        if key_val > u32::MAX as f64 {
            return Err(WasmDppError::invalid_argument(format!(
                "Key id '{}' exceeds the maximum limit for u32.",
                key_str
            )));
        }

        let key_id = KeyID::from(key_val as u32);

        let js_key = Reflect::get(&pub_keys_object, &key).map_err(|err| {
            let message = err.error_message();
            WasmDppError::invalid_argument(format!(
                "unable to access loaded public key '{}': {}",
                key_val as u32, message
            ))
        })?;

        let platform_value = serialization::platform_value_from_object(&js_key)?;
        // Canonical `ValueConvertible::from_object` dispatches on the
        // value's `$formatVersion` tag (the outer `IdentityPublicKey`
        // enum is internally tagged). The legacy version-aware form
        // produced identical output for V0 (the only structure version
        // currently defined).
        let pub_key = <IdentityPublicKey as dpp::serialization::ValueConvertible>::from_object(
            platform_value,
        )
        .map_err(WasmDppError::from)?;
        map.insert(key_id, pub_key);
    }

    Ok(map)
}

/// Parse loaded public keys from JSON (where values are JSON objects from toJSON)
pub fn value_to_loaded_public_keys_from_json(
    loaded_public_keys: &JsValue,
    _platform_version: &PlatformVersion,
) -> WasmDppResult<BTreeMap<KeyID, IdentityPublicKey>> {
    let mut map = BTreeMap::new();
    let pub_keys_object = try_to_object(loaded_public_keys.clone(), "loadedPublicKeys")?;
    let keys = Object::keys(&pub_keys_object);

    for key in keys.iter() {
        let key_str = key
            .as_string()
            .ok_or_else(|| WasmDppError::invalid_argument("Key identifier must be a string"))?;
        let key_val: f64 = key_str.parse().map_err(|_| {
            WasmDppError::invalid_argument(format!("Key identifier '{}' must be numeric", key_str))
        })?;

        if key_val > u32::MAX as f64 {
            return Err(WasmDppError::invalid_argument(format!(
                "Key id '{}' exceeds the maximum limit for u32.",
                key_str
            )));
        }

        let key_id = KeyID::from(key_val as u32);

        let js_key = Reflect::get(&pub_keys_object, &key).map_err(|err| {
            let message = err.error_message();
            WasmDppError::invalid_argument(format!(
                "unable to access loaded public key '{}': {}",
                key_val as u32, message
            ))
        })?;

        let json_value: serde_json::Value =
            serde_wasm_bindgen::from_value(js_key).map_err(|e| {
                WasmDppError::serialization(format!("IdentityPublicKey fromJSON: {}", e))
            })?;
        // Canonical JsonConvertible — base64 strings for binary fields.
        use dpp::serialization::JsonConvertible;
        let pub_key = IdentityPublicKey::from_json(json_value).map_err(WasmDppError::from)?;
        map.insert(key_id, pub_key);
    }

    Ok(map)
}
