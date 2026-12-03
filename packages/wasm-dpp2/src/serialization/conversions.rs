//! Format-aware serialization helpers for WASM.
//!
//! This module provides serialization/deserialization helpers that use serde's
//! `is_human_readable()` mechanism to determine output format:
//! - Human-readable (JSON): identifiers as Base58 strings, bytes as base64
//! - Non-human-readable (binary/WASM): identifiers as bytes → Uint8Array
//!
//! ## Main API
//!
//! For WASM types implementing `Serialize`/`Deserialize`:
//! - [`to_json`] / [`from_json`] - Human-readable format (base58 identifiers, base64 bytes)
//! - [`to_object`] / [`from_object`] - Binary format (Uint8Array for bytes, BigInt for u64)
//!
//! For converting between JsValue and Rust types:
//! - [`js_value_to_json`] - JsValue → serde_json::Value (handles BigInt, WASM objects)
//! - [`json_to_js_value`] - serde_json::Value → JsValue
//! - [`js_value_to_platform_value`] - JsValue → platform_value::Value
//!
//! For platform_value specifically:
//! - [`platform_value_to_object`] / [`platform_value_from_object`] - Binary format
//! - [`platform_value_to_json`] - Human-readable format

use crate::error::{WasmDppError, WasmDppResult};
use crate::utils::define_own_property;
use dpp::platform_value;
use js_sys::Object;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::*;

/// Try to call toJSON() on a WASM object if it has one.
///
/// Returns Some(result) if the object has a toJSON method and it succeeds,
/// None otherwise (for plain objects, arrays, primitives, etc.)
fn try_call_to_json(value: &JsValue) -> Option<JsValue> {
    if !value.is_object() || value.is_null() || js_sys::Array::is_array(value) {
        return None;
    }

    // Check for toJSON method
    let to_json_fn = js_sys::Reflect::get(value, &JsValue::from_str("toJSON")).ok()?;
    if !to_json_fn.is_function() {
        return None;
    }

    let func: js_sys::Function = to_json_fn.into();
    func.call0(value).ok()
}

/// Convert JsValue to serde_json::Value, handling BigInt values and WASM objects.
///
/// This function:
/// - Converts BigInt values to strings (JSON doesn't support BigInt natively)
/// - For WASM objects with a `toJSON` method, calls that method first to get proper JSON
/// - Falls back to serde_wasm_bindgen conversion for plain objects
pub fn js_value_to_json(value: &JsValue) -> WasmDppResult<JsonValue> {
    // Check if the value has a toJSON method (WASM objects like DataContractWasm, IdentityWasm)
    if let Some(json_result) = try_call_to_json(value) {
        // Recursively convert the result (it might contain BigInt or nested WASM objects)
        return js_value_to_json(&json_result);
    }

    let normalized = normalize_js_value_for_json(value)?;
    serde_wasm_bindgen::from_value(normalized).map_err(|e| {
        WasmDppError::serialization(format!("Failed to convert JsValue to JSON: {}", e))
    })
}

/// Convert serde_json::Value to JsValue using JSON-compatible serialization.
///
/// This ensures objects become plain JS objects (not Maps).
pub fn json_to_js_value(value: &JsonValue) -> WasmDppResult<JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::json_compatible();
    value.serialize(&serializer).map_err(|e| {
        WasmDppError::serialization(format!("Failed to convert JSON to JsValue: {}", e))
    })
}

/// Recursively normalizes a JsValue for JSON conversion.
///
/// This converts:
/// - WASM objects with toJSON() method - calls toJSON() and normalizes the result
/// - BigInt values to strings (JSON doesn't support BigInt natively)
/// - Uint8Array to plain arrays (so they serialize as JSON number arrays)
/// - JavaScript Map to plain objects
/// - Recursively processes nested objects and arrays
///
/// Performance: Uses fast path for primitives, only recursively processes objects/arrays.
///
/// `pub(crate)` so wrappers whose `to_object()` embeds JS `Map`s (e.g.
/// shielded proof-result wrappers backed by `js_sys::Map`) can call this in
/// their `to_json()` to get a `JSON.stringify`-friendly form.
pub(crate) fn normalize_js_value_for_json(value: &JsValue) -> WasmDppResult<JsValue> {
    // Fast path: primitives that can't contain BigInt or need conversion
    if value.is_string()
        || value.as_f64().is_some()
        || value.is_null()
        || value.is_undefined()
        || value.as_bool().is_some()
    {
        return Ok(value.clone());
    }

    // Convert BigInt to string (JSON doesn't support BigInt)
    if value.is_bigint() {
        let bigint: js_sys::BigInt = value.clone().into();
        let bigint_str = bigint
            .to_string(10)
            .map(|s| s.into())
            .unwrap_or_else(|_| "0".to_string());
        return Ok(JsValue::from_str(&bigint_str));
    }

    // Convert Uint8Array to plain array for JSON compatibility
    if value.is_instance_of::<js_sys::Uint8Array>() {
        let uint8_array: js_sys::Uint8Array = value.clone().into();
        let plain_array = js_sys::Array::from(&uint8_array);
        return Ok(plain_array.into());
    }

    // Convert JavaScript Map to an object for JSON compatibility
    // Maps don't have enumerable properties, so Object.keys() returns empty array
    if value.is_instance_of::<js_sys::Map>() {
        return normalize_map_for_json(value);
    }

    // Handle arrays - recursively normalize each element
    if js_sys::Array::is_array(value) {
        let arr = js_sys::Array::from(value);
        let new_arr = js_sys::Array::new();
        for i in 0..arr.length() {
            let elem = arr.get(i);
            let normalized = normalize_js_value_for_json(&elem)?;
            new_arr.push(&normalized);
        }
        return Ok(new_arr.into());
    }

    // Handle objects - check for toJSON method first (WASM objects), then normalize properties
    if value.is_object() && !value.is_null() {
        // Try to call toJSON() on WASM objects (Identity, Identifier, DataContract, etc.)
        if let Some(json_result) = try_call_to_json(value) {
            // Recursively normalize the result (might contain BigInt, nested objects, etc.)
            return normalize_js_value_for_json(&json_result);
        }

        // Plain object - normalize each property
        let obj = Object::from(value.clone());
        let new_obj = Object::new();
        let keys = Object::keys(&obj);
        for i in 0..keys.length() {
            let key = keys.get(i);
            if let Some(key_str) = key.as_string() {
                let prop_value = js_sys::Reflect::get(value, &key).map_err(|e| {
                    WasmDppError::serialization(format!("Failed to get property: {:?}", e))
                })?;
                let normalized = normalize_js_value_for_json(&prop_value)?;
                // Defined, not set: a key named `__proto__` stays an own property
                define_own_property(&new_obj, &key_str, normalized)?;
            }
        }
        return Ok(new_obj.into());
    }

    // Anything else (Symbol, Function, etc.): pass through
    Ok(value.clone())
}

/// Convert a JavaScript Map key to a string for JSON object keys.
fn map_key_to_string(key: &JsValue) -> String {
    // String keys - use as-is
    if let Some(s) = key.as_string() {
        return s;
    }

    // Number keys - convert to string
    if key.as_f64().is_some() {
        return js_sys::Number::from(key.clone())
            .to_string(10)
            .map(|s| s.into())
            .unwrap_or_else(|_| "0".to_string());
    }

    // BigInt keys - convert to string
    if key.is_bigint() {
        let bigint: js_sys::BigInt = key.clone().into();
        return bigint
            .to_string(10)
            .map(|s| s.into())
            .unwrap_or_else(|_| "0".to_string());
    }

    // Objects with toString (like Identifier) - call toString()
    if let Ok(to_string_fn) = js_sys::Reflect::get(key, &JsValue::from_str("toString"))
        && to_string_fn.is_function()
    {
        let func: js_sys::Function = to_string_fn.into();
        if let Ok(str_result) = func.call0(key)
            && let Some(s) = str_result.as_string()
        {
            return s;
        }
    }

    // Fallback - use debug representation
    format!("{:?}", key)
}

/// Convert a JavaScript Map to a plain object for JSON serialization.
fn normalize_map_for_json(value: &JsValue) -> WasmDppResult<JsValue> {
    let map: js_sys::Map = value.clone().into();
    let new_obj = Object::new();

    // We need to collect errors from the closure since for_each doesn't support Result
    let error: std::cell::RefCell<Option<WasmDppError>> = std::cell::RefCell::new(None);

    map.for_each(&mut |val, key| {
        // Skip if we already have an error
        if error.borrow().is_some() {
            return;
        }

        let key_str = map_key_to_string(&key);

        // Normalize the value - handle WASM objects, BigInt, nested Maps, etc.
        match normalize_js_value_for_json(&val) {
            Ok(normalized_val) => {
                if let Err(e) = define_own_property(&new_obj, &key_str, normalized_val) {
                    *error.borrow_mut() = Some(e);
                }
            }
            Err(e) => {
                *error.borrow_mut() = Some(e);
            }
        }
    });

    // Check if any error occurred during iteration
    if let Some(e) = error.into_inner() {
        return Err(e);
    }

    Ok(new_obj.into())
}

/// Serialize to JsValue as a JS object (non-human-readable).
///
/// Serializes through platform_value (non-human-readable) then converts to JsValue.
/// Identifiers become Uint8Array, u64/i64 become BigInt.
pub fn to_object<T: Serialize>(value: &T) -> WasmDppResult<JsValue> {
    let pv = platform_value::to_value(value)
        .map_err(|e| WasmDppError::serialization(format!("toObject: {}", e)))?;
    platform_value_to_object(&pv)
}

/// Deserialize from JsValue (non-human-readable).
///
/// Converts JsValue to platform_value then deserializes.
/// Expects Identifiers as Uint8Array, u64/i64 as BigInt.
pub fn from_object<T: DeserializeOwned>(value: JsValue) -> WasmDppResult<T> {
    let pv = platform_value_from_object(&value)?;
    platform_value::from_value(pv)
        .map_err(|e| WasmDppError::serialization(format!("fromObject: {}", e)))
}

/// Serialize to JsValue as JSON-compatible (human-readable).
///
/// Uses serde_json (human-readable) so types like Identifier serialize as base58 strings,
/// BinaryData as base64 strings, etc. Large u64/i64 values are stringified at the serde
/// level via `#[serde(with = "...")]` on the fields.
pub fn to_json<T: Serialize>(value: &T) -> WasmDppResult<JsValue> {
    let json = serde_json::to_value(value)
        .map_err(|e| WasmDppError::serialization(format!("toJSON: {}", e)))?;
    json_to_js_value(&json)
}

/// Serialize serde_json::Value to JsValue as JSON-compatible (human-readable).
///
/// Like `to_json` but WITHOUT `serialize_large_number_types_as_strings` because
/// serde_json::Value routes ALL integers (even u8/u16/u32) through serialize_u64/i64,
/// which would incorrectly stringify small numbers.
pub fn json_value_to_js(value: &serde_json::Value) -> WasmDppResult<JsValue> {
    let serializer =
        serde_wasm_bindgen::Serializer::json_compatible().serialize_human_readable(true);
    value
        .serialize(&serializer)
        .map_err(|e| WasmDppError::serialization(format!("toJSON: {}", e)))
}

/// Deserialize from JsValue (human-readable JSON).
///
/// Converts JsValue to serde_json::Value then deserializes. Large number strings
/// are handled at the serde level via `#[serde(with = "...")]` on the fields.
pub fn from_json<T: DeserializeOwned>(value: JsValue) -> WasmDppResult<T> {
    let json = js_value_to_json(&value)?;
    serde_json::from_value(json)
        .map_err(|e| WasmDppError::serialization(format!("fromJSON: {}", e)))
}

/// Serialize platform_value::Value to JsValue as a JS object (non-human-readable).
///
/// Uses serialize_maps_as_objects(true) to ensure objects are plain JS objects.
/// Uses `serialize_bytes_as_arrays(false)` so bytes become Uint8Array (expected by JS API).
/// Uses `serialize_large_number_types_as_bigints(true)` for u64/i64 -> BigInt.
///
/// Pre-walks the tree to stringify non-Text map keys. JS plain objects require
/// string keys, but rs-dpp's `MapKeySerializer` (since the typed-key fix in
/// commit ec43a2a4e2) preserves the source variant — so a `BTreeMap<u32, _>`
/// emits `Value::U32` keys, a `BTreeMap<Identifier, _>` emits `Value::Identifier`
/// keys, etc. Without this normalization, `serde_wasm_bindgen` fails with
/// "Map key is not a string and cannot be an object key" on round-trip
/// for types like `PartialIdentity::loaded_public_keys` (`BTreeMap<KeyID, _>`).
pub fn platform_value_to_object(value: &platform_value::Value) -> WasmDppResult<JsValue> {
    let normalized = stringify_map_keys_for_object(value);
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_maps_as_objects(true)
        .serialize_bytes_as_arrays(false)
        .serialize_large_number_types_as_bigints(true);
    normalized
        .serialize(&serializer)
        .map_err(|e| WasmDppError::serialization(format!("platform_value_to_object: {}", e)))
}

/// Recursively normalize a `Value` tree so that all `Map` keys are `Value::Text`.
/// Identifiers become base58 strings (matches the `Identifier` JSON convention),
/// bytes become base64, integers and bools use their `Display` form. Other
/// variants pass through (will fail downstream if they end up as a map key).
fn stringify_map_keys_for_object(value: &platform_value::Value) -> platform_value::Value {
    use dpp::platform_value::Value;
    match value {
        Value::Map(entries) => Value::Map(
            entries
                .iter()
                .map(|(k, v)| (stringify_key(k), stringify_map_keys_for_object(v)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(stringify_map_keys_for_object).collect())
        }
        other => other.clone(),
    }
}

fn stringify_key(key: &platform_value::Value) -> platform_value::Value {
    use dpp::platform_value::Value;
    use dpp::platform_value::string_encoding::{Encoding, encode};
    match key {
        Value::Text(_) => key.clone(),
        Value::U8(n) => Value::Text(n.to_string()),
        Value::U16(n) => Value::Text(n.to_string()),
        Value::U32(n) => Value::Text(n.to_string()),
        Value::U64(n) => Value::Text(n.to_string()),
        Value::I8(n) => Value::Text(n.to_string()),
        Value::I16(n) => Value::Text(n.to_string()),
        Value::I32(n) => Value::Text(n.to_string()),
        Value::I64(n) => Value::Text(n.to_string()),
        Value::Bool(b) => Value::Text(b.to_string()),
        Value::Identifier(bytes) => Value::Text(encode(bytes, Encoding::Base58)),
        Value::Bytes(bytes) => Value::Text(encode(bytes, Encoding::Base64)),
        Value::Bytes20(bytes) => Value::Text(encode(bytes, Encoding::Base64)),
        Value::Bytes32(bytes) => Value::Text(encode(bytes, Encoding::Base64)),
        Value::Bytes36(bytes) => Value::Text(encode(bytes, Encoding::Base64)),
        // Float / Null / Array / Map / Tag / EnumU8 fall through to the
        // serializer, which will surface a clear error if they ever appear
        // as a map key (none of the rs-dpp domain types use them this way).
        other => other.clone(),
    }
}

/// Serialize platform_value::Value to JsValue as a JS object like
/// [`platform_value_to_object`], but with `Value::Identifier` VALUES as
/// base58 strings (matching the `Identifier` JSON convention and the
/// base58 form query where-clauses accept). `Value::Bytes*` still become
/// Uint8Array. This is the document `properties` surface: every typed
/// decode path (binary document deserialization, index-key synthesis)
/// produces `Value::Identifier` for identifier-typed properties, so the
/// variant alone marks them — no document-type schema is needed here.
pub fn platform_value_to_object_with_base58_identifiers(
    value: &platform_value::Value,
) -> WasmDppResult<JsValue> {
    platform_value_to_object(&identifier_values_to_base58(value))
}

/// A JS object holding each `(name, value)` as an own, enumerable data property, so a name like
/// an inherited accessor (`__proto__`) is a property, not a call to the accessor: what the
/// fields a document carries by name need, whatever the names are.
pub fn object_with_own_properties<K: AsRef<str>>(
    entries: impl IntoIterator<Item = (K, JsValue)>,
) -> WasmDppResult<Object> {
    let object = Object::new();
    for (name, value) in entries {
        define_own_property(&object, name.as_ref(), value)?;
    }
    Ok(object)
}

/// The values a moderator's removal record keeps of a document, by property path, as a JS
/// object: each value as the document's `properties` show it (identifiers as base58 strings,
/// other bytes as Uint8Arrays, large integers as bigints), every key of it, at any depth, an
/// own property. [`normalize_js_value_for_json`] turns it into its JSON form.
pub fn kept_fields_to_js(
    kept_fields: &BTreeMap<String, platform_value::Value>,
) -> WasmDppResult<JsValue> {
    let entries = kept_fields
        .iter()
        .map(|(path, value)| Ok((path.as_str(), kept_value_to_js(value)?)))
        .collect::<WasmDppResult<Vec<_>>>()?;
    Ok(object_with_own_properties(entries)?.into())
}

/// One kept value as [`kept_fields_to_js`] shows it: an object's members and an array's
/// elements converted the same way, so a member named `__proto__` is the object's own.
fn kept_value_to_js(value: &platform_value::Value) -> WasmDppResult<JsValue> {
    match value {
        platform_value::Value::Map(entries) => {
            let entries = entries
                .iter()
                .map(|(key, value)| {
                    let key = match stringify_key(key) {
                        platform_value::Value::Text(key) => key,
                        key => {
                            return Err(WasmDppError::serialization(format!(
                                "a kept object has a key that is no text: {key:?}"
                            )));
                        }
                    };
                    Ok((key, kept_value_to_js(value)?))
                })
                .collect::<WasmDppResult<Vec<_>>>()?;
            Ok(object_with_own_properties(entries)?.into())
        }
        platform_value::Value::Array(items) => {
            let array = js_sys::Array::new();
            for item in items {
                array.push(&kept_value_to_js(item)?);
            }
            Ok(array.into())
        }
        scalar => platform_value_to_object_with_base58_identifiers(scalar),
    }
}

/// Recursively convert `Value::Identifier` values to base58 `Value::Text`.
/// Map keys are left alone — [`stringify_map_keys_for_object`] already
/// renders identifier keys as base58.
fn identifier_values_to_base58(value: &platform_value::Value) -> platform_value::Value {
    use dpp::platform_value::Value;
    use dpp::platform_value::string_encoding::{Encoding, encode};
    match value {
        Value::Identifier(bytes) => Value::Text(encode(bytes, Encoding::Base58)),
        Value::Map(entries) => Value::Map(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), identifier_values_to_base58(v)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(identifier_values_to_base58).collect())
        }
        other => other.clone(),
    }
}

/// Serialize platform_value::Value to JsValue as JSON-compatible (human-readable).
///
/// Converts Value::Identifier and Value::Bytes to base58/base64 strings for JSON compatibility.
/// Note: platform_value routes all integers through u64/i64, so large number stringification
/// at the serde level doesn't apply here. Values from platform_value are already safely
/// represented as JS numbers or BigInt.
pub fn platform_value_to_json(value: &platform_value::Value) -> WasmDppResult<JsValue> {
    let converted = convert_value_for_json(value);
    let json = serde_json::to_value(&converted)
        .map_err(|e| WasmDppError::serialization(format!("platform_value_to_json: {}", e)))?;
    json_to_js_value(&json)
}

/// Convert platform_value::Value for JSON serialization.
/// Transforms binary types to their string representations.
fn convert_value_for_json(value: &platform_value::Value) -> platform_value::Value {
    use dpp::platform_value::string_encoding::{Encoding, encode};

    match value {
        platform_value::Value::Identifier(bytes) => {
            platform_value::Value::Text(encode(bytes, Encoding::Base58))
        }
        platform_value::Value::Bytes(bytes) => {
            platform_value::Value::Text(encode(bytes, Encoding::Base64))
        }
        platform_value::Value::Bytes20(bytes) => {
            platform_value::Value::Text(encode(bytes, Encoding::Base64))
        }
        platform_value::Value::Bytes32(bytes) => {
            platform_value::Value::Text(encode(bytes, Encoding::Base64))
        }
        platform_value::Value::Bytes36(bytes) => {
            platform_value::Value::Text(encode(bytes, Encoding::Base64))
        }
        platform_value::Value::Map(map) => platform_value::Value::Map(
            map.iter()
                .map(|(k, v)| {
                    // Map keys must be strings on the JSON side. Stringify
                    // any non-Text variants (u32 KeyID, Identifier, bytes,
                    // etc.) per the same convention as
                    // `platform_value_to_object`. Then descend into the
                    // value to convert nested binary types.
                    (stringify_key(k), convert_value_for_json(v))
                })
                .collect(),
        ),
        platform_value::Value::Array(arr) => {
            platform_value::Value::Array(arr.iter().map(convert_value_for_json).collect())
        }
        other => other.clone(),
    }
}

/// Deserialize JsValue to platform_value::Value.
///
/// serde-wasm-bindgen's deserialize_any handles Uint8Array via visit_byte_buf, which creates
/// Value::Bytes. BigInt is handled via visit_i64/visit_u64.
///
/// Takes `&JsValue` to allow Deref coercion from js_sys types.
pub fn platform_value_from_object(value: &JsValue) -> WasmDppResult<platform_value::Value> {
    serde_wasm_bindgen::from_value(value.clone())
        .map_err(|e| WasmDppError::serialization(format!("platform_value_from_object: {}", e)))
}

/// Convert a JsValue to platform_value::Value, properly handling BigInt and Uint8Array.
pub fn js_value_to_platform_value(value: &JsValue) -> WasmDppResult<platform_value::Value> {
    // Null
    if value.is_null() || value.is_undefined() {
        return Ok(platform_value::Value::Null);
    }

    // Boolean
    if let Some(b) = value.as_bool() {
        return Ok(platform_value::Value::Bool(b));
    }

    // Number (f64) - try to convert to integer if it's a whole number
    if let Some(num) = value.as_f64() {
        // Check if it's a whole number that fits in i64/u64
        if num.fract() == 0.0 {
            if num >= 0.0 && num <= u64::MAX as f64 {
                return Ok(platform_value::Value::U64(num as u64));
            } else if num >= i64::MIN as f64 && num < 0.0 {
                return Ok(platform_value::Value::I64(num as i64));
            }
        }
        return Ok(platform_value::Value::Float(num));
    }

    // BigInt - convert to appropriate integer type
    if value.is_bigint() {
        let bigint: js_sys::BigInt = value.clone().into();
        // Get string representation and parse
        let bigint_str: String = bigint
            .to_string(10)
            .map(|s| s.into())
            .unwrap_or_else(|_| "0".to_string());

        // Try parsing as u64 first (most common for revision, timestamps, etc.)
        if let Ok(val) = bigint_str.parse::<u64>() {
            return Ok(platform_value::Value::U64(val));
        }
        // Try i64 for negative values
        if let Ok(val) = bigint_str.parse::<i64>() {
            return Ok(platform_value::Value::I64(val));
        }
        // Try u128/i128 for larger values
        if let Ok(val) = bigint_str.parse::<u128>() {
            return Ok(platform_value::Value::U128(val));
        }
        if let Ok(val) = bigint_str.parse::<i128>() {
            return Ok(platform_value::Value::I128(val));
        }
        // Fall back to string if it doesn't fit
        return Ok(platform_value::Value::Text(bigint_str));
    }

    // String
    if let Some(s) = value.as_string() {
        return Ok(platform_value::Value::Text(s));
    }

    // Uint8Array - convert to bytes
    if value.is_instance_of::<js_sys::Uint8Array>() {
        let uint8_array: js_sys::Uint8Array = value.clone().into();
        let bytes = uint8_array.to_vec();
        // Check for identifier (32 bytes)
        if bytes.len() == 32 {
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&bytes);
            return Ok(platform_value::Value::Identifier(arr));
        }
        return Ok(platform_value::Value::Bytes(bytes));
    }

    // Array
    if js_sys::Array::is_array(value) {
        let arr = js_sys::Array::from(value);
        let mut result = Vec::new();
        for i in 0..arr.length() {
            let elem = arr.get(i);
            result.push(js_value_to_platform_value(&elem)?);
        }
        return Ok(platform_value::Value::Array(result));
    }

    // Object (Map)
    if value.is_object() {
        let obj = Object::from(value.clone());
        let keys = Object::keys(&obj);
        let mut map = Vec::new();
        for i in 0..keys.length() {
            let key = keys.get(i);
            if let Some(key_str) = key.as_string() {
                let prop_value = js_sys::Reflect::get(value, &key).map_err(|e| {
                    WasmDppError::serialization(format!("Failed to get property: {:?}", e))
                })?;
                let converted = js_value_to_platform_value(&prop_value)?;
                map.push((platform_value::Value::Text(key_str), converted));
            }
        }
        return Ok(platform_value::Value::Map(map));
    }

    // Fallback
    Err(WasmDppError::serialization(
        "Unsupported JsValue type for platform_value conversion".to_string(),
    ))
}

/// Test helper: Convert a JsValue to a JSON-compatible JsValue.
///
/// This function is exposed for testing purposes to validate the Map normalization
/// and BigInt handling logic in unit tests. It calls `js_value_to_json` internally
/// and converts the result back to a JsValue.
///
/// # Example (JavaScript)
/// ```javascript
/// const map = new Map([['key', 'value']]);
/// const json = testJsValueToJson(map);
/// console.log(json); // { key: 'value' }
/// ```
#[wasm_bindgen(js_name = "testJsValueToJson")]
pub fn test_js_value_to_json(value: &JsValue) -> Result<JsValue, WasmDppError> {
    let json_value = js_value_to_json(value)?;
    json_to_js_value(&json_value)
}

/// Macro to implement `toObject`, `fromObject`, `toJSON`, and `fromJSON` methods
/// for a wasm_bindgen newtype that wraps an rs-dpp type with `JsonConvertible + ValueConvertible`.
///
/// Delegates to the **inner** type's trait methods, then handles JS boundary concerns
/// (large number stringification, platform_value ↔ JsValue conversion).
///
/// Use [`impl_wasm_conversions_serde!`] instead when the inner type does NOT have
/// `JsonConvertible + ValueConvertible` trait impls.
///
/// # Usage
///
/// ```ignore
/// // Basic form: WasmType(InnerType), JsClassName
/// impl_wasm_conversions_inner!(MyTypeWasm, MyInnerType, MyType);
///
/// // With typed return types for better TypeScript support:
/// impl_wasm_conversions_inner!(MyTypeWasm, MyInnerType, MyType, MyTypeObjectJs, MyTypeJSONJs);
/// ```
#[macro_export]
macro_rules! impl_wasm_conversions_inner {
    // Three-argument form: returns JsValue
    ($wasm_ty:ty, $inner_ty:ty, $js_class:ident) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $js_class)]
        impl $wasm_ty {
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toObject")]
            pub fn to_object(&self) -> Result<wasm_bindgen::JsValue, $crate::error::WasmDppError> {
                use dpp::serialization::ValueConvertible;
                let pv = self.0.to_object().map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("toObject: {}", e))
                })?;
                $crate::serialization::conversions::platform_value_to_object(&pv)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromObject")]
            pub fn from_object(
                obj: wasm_bindgen::JsValue,
            ) -> Result<$wasm_ty, $crate::error::WasmDppError> {
                use dpp::serialization::ValueConvertible;
                let pv = $crate::serialization::conversions::platform_value_from_object(&obj)?;
                let inner = <$inner_ty>::from_object(pv).map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("fromObject: {}", e))
                })?;
                Ok(Self(inner))
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toJSON")]
            pub fn to_json(&self) -> Result<wasm_bindgen::JsValue, $crate::error::WasmDppError> {
                use dpp::serialization::JsonConvertible;
                let json = self.0.to_json().map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("toJSON: {}", e))
                })?;
                $crate::serialization::conversions::json_to_js_value(&json)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromJSON")]
            pub fn from_json(
                js: wasm_bindgen::JsValue,
            ) -> Result<$wasm_ty, $crate::error::WasmDppError> {
                use dpp::serialization::JsonConvertible;
                let json = $crate::serialization::conversions::js_value_to_json(&js)?;
                let inner = <$inner_ty>::from_json(json).map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("fromJSON: {}", e))
                })?;
                Ok(Self(inner))
            }
        }
    };

    // Six-argument form: the five-argument form, with `fromObject` reading its own input type,
    // for a type whose reader takes less than `toObject` writes (fields it defaults or takes as
    // absent)
    (
        $wasm_ty:ty,
        $inner_ty:ty,
        $js_class:ident,
        $object_type:ty,
        $json_type:ty,
        $object_input_type:ty
    ) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $js_class)]
        impl $wasm_ty {
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toObject")]
            pub fn to_object(&self) -> Result<$object_type, $crate::error::WasmDppError> {
                #[allow(unused_imports)]
                use dpp::serialization::ValueConvertible;
                let pv = self.0.to_object().map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("toObject: {}", e))
                })?;
                $crate::serialization::conversions::platform_value_to_object(&pv).map(Into::into)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromObject")]
            pub fn from_object(
                obj: $object_input_type,
            ) -> Result<$wasm_ty, $crate::error::WasmDppError> {
                use dpp::serialization::ValueConvertible;
                let pv =
                    $crate::serialization::conversions::platform_value_from_object(&obj.into())?;
                let inner = <$inner_ty>::from_object(pv).map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("fromObject: {}", e))
                })?;
                Ok(Self(inner))
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toJSON")]
            pub fn to_json(&self) -> Result<$json_type, $crate::error::WasmDppError> {
                use dpp::serialization::JsonConvertible;
                let json = self.0.to_json().map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("toJSON: {}", e))
                })?;
                $crate::serialization::conversions::json_to_js_value(&json).map(Into::into)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromJSON")]
            pub fn from_json(js: $json_type) -> Result<$wasm_ty, $crate::error::WasmDppError> {
                use dpp::serialization::JsonConvertible;
                let json = $crate::serialization::conversions::js_value_to_json(&js.into())?;
                let inner = <$inner_ty>::from_json(json).map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("fromJSON: {}", e))
                })?;
                Ok(Self(inner))
            }
        }
    };

    // Five-argument form: with typed Object and JSON return types
    ($wasm_ty:ty, $inner_ty:ty, $js_class:ident, $object_type:ty, $json_type:ty) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $js_class)]
        impl $wasm_ty {
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toObject")]
            pub fn to_object(&self) -> Result<$object_type, $crate::error::WasmDppError> {
                #[allow(unused_imports)]
                use dpp::serialization::ValueConvertible;
                let pv = self.0.to_object().map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("toObject: {}", e))
                })?;
                $crate::serialization::conversions::platform_value_to_object(&pv).map(Into::into)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromObject")]
            pub fn from_object(obj: $object_type) -> Result<$wasm_ty, $crate::error::WasmDppError> {
                use dpp::serialization::ValueConvertible;
                let pv =
                    $crate::serialization::conversions::platform_value_from_object(&obj.into())?;
                let inner = <$inner_ty>::from_object(pv).map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("fromObject: {}", e))
                })?;
                Ok(Self(inner))
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toJSON")]
            pub fn to_json(&self) -> Result<$json_type, $crate::error::WasmDppError> {
                use dpp::serialization::JsonConvertible;
                let json = self.0.to_json().map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("toJSON: {}", e))
                })?;
                $crate::serialization::conversions::json_to_js_value(&json).map(Into::into)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromJSON")]
            pub fn from_json(js: $json_type) -> Result<$wasm_ty, $crate::error::WasmDppError> {
                use dpp::serialization::JsonConvertible;
                let json = $crate::serialization::conversions::js_value_to_json(&js.into())?;
                let inner = <$inner_ty>::from_json(json).map_err(|e| {
                    $crate::error::WasmDppError::serialization(format!("fromJSON: {}", e))
                })?;
                Ok(Self(inner))
            }
        }
    };
}

/// Macro to implement `toObject`, `fromObject`, `toJSON`, and `fromJSON` methods
/// for a wasm-only DTO that has `#[derive(Serialize, Deserialize)]` directly.
///
/// Use this for wasm wrappers that decompose an rs-dpp enum variant into a
/// named-field struct (e.g., spreading `StateTransitionProofResult::Verified...`
/// tuple variants into per-variant JS classes), where there is no rs-dpp
/// domain type to delegate to.
///
/// For wasm wrappers around an rs-dpp domain type that has
/// `JsonConvertible + ValueConvertible`, use [`impl_wasm_conversions_inner!`]
/// instead — it delegates to the canonical traits and is the preferred path.
///
/// # Usage
///
/// ```ignore
/// // Basic form: returns JsValue for all methods
/// impl_wasm_conversions_serde!(MyTypeWasm, MyType);
///
/// // With typed return types for better TypeScript support:
/// impl_wasm_conversions_serde!(MyTypeWasm, MyType, MyTypeObjectJs, MyTypeJSONJs);
/// ```
#[macro_export]
macro_rules! impl_wasm_conversions_serde {
    // Two-argument form: returns JsValue
    ($ty:ty, $js_class:ident) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $js_class)]
        impl $ty {
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toObject")]
            pub fn to_object(&self) -> Result<wasm_bindgen::JsValue, $crate::error::WasmDppError> {
                $crate::serialization::conversions::to_object(self)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromObject")]
            pub fn from_object(
                obj: wasm_bindgen::JsValue,
            ) -> Result<$ty, $crate::error::WasmDppError> {
                $crate::serialization::conversions::from_object(obj)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toJSON")]
            pub fn to_json(&self) -> Result<wasm_bindgen::JsValue, $crate::error::WasmDppError> {
                $crate::serialization::conversions::to_json(self)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromJSON")]
            pub fn from_json(
                js: wasm_bindgen::JsValue,
            ) -> Result<$ty, $crate::error::WasmDppError> {
                $crate::serialization::conversions::from_json(js)
            }
        }
    };

    // Four-argument form: with typed Object and JSON return types
    ($ty:ty, $js_class:ident, $object_type:ty, $json_type:ty) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $js_class)]
        impl $ty {
            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toObject")]
            pub fn to_object(&self) -> Result<$object_type, $crate::error::WasmDppError> {
                $crate::serialization::conversions::to_object(self).map(Into::into)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromObject")]
            pub fn from_object(obj: $object_type) -> Result<$ty, $crate::error::WasmDppError> {
                $crate::serialization::conversions::from_object(obj.into())
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "toJSON")]
            pub fn to_json(&self) -> Result<$json_type, $crate::error::WasmDppError> {
                $crate::serialization::conversions::to_json(self).map(Into::into)
            }

            #[wasm_bindgen::prelude::wasm_bindgen(js_name = "fromJSON")]
            pub fn from_json(js: $json_type) -> Result<$ty, $crate::error::WasmDppError> {
                $crate::serialization::conversions::from_json(js.into())
            }
        }
    };
}
