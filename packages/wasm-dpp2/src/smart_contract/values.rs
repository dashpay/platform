//! The forms of `ContractInput` and `ContractOutput`.

use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::IdentifierWasm;
use crate::serialization::conversions::{
    identifier_values_to_base58, js_value_to_platform_value, platform_value_to_object_with_own_keys,
};
use crate::utils::IntoWasm;
use dpp::platform_value::{self, Value};
use dpp::smart_contract::abi::value::MAX_VALUE_DEPTH;
use js_sys::{Array, Number, Object, Uint8Array};
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};

/// An action holds values of its own, some way down.
const MAX_INPUT_DEPTH: usize = 2 * MAX_VALUE_DEPTH;

/// Reads a value in any form a `ContractInput` allows.
pub fn contract_input_from_js<T: DeserializeOwned>(value: &JsValue) -> WasmDppResult<T> {
    platform_value::from_value(input_value(value, 0)?)
        .map_err(|error| WasmDppError::invalid_argument(error.to_string()))
}

/// Reads the arguments of a method, in the order it takes them. Unlike a value read with
/// [`contract_input_from_js`], an identifier among them stays one.
pub fn contract_arguments_from_js(arguments: &JsValue) -> WasmDppResult<Vec<Value>> {
    if arguments.is_undefined() {
        return Ok(vec![]);
    }
    match input_value(arguments, 0)? {
        Value::Array(arguments) => Ok(arguments),
        _ => Err(WasmDppError::invalid_argument(
            "arguments must be an array".to_string(),
        )),
    }
}

/// Writes a value as `ContractOutput`.
pub fn contract_output_to_js<T: Serialize>(value: &T) -> WasmDppResult<JsValue> {
    let value = platform_value::to_value(value)
        .map_err(|error| WasmDppError::serialization(error.to_string()))?;
    contract_value_to_js(&value)
}

/// Writes a value a contract may have made. Its keys can be any text, so each is a property of the
/// object itself.
pub fn contract_value_to_js(value: &Value) -> WasmDppResult<JsValue> {
    platform_value_to_object_with_own_keys(&identifier_values_to_base58(value))
}

fn input_value(value: &JsValue, depth: usize) -> WasmDppResult<Value> {
    if depth > MAX_INPUT_DEPTH {
        return Err(WasmDppError::invalid_argument(
            "the value contains itself, or is nested too deeply",
        ));
    }
    if let Some(bytes) = value.dyn_ref::<Uint8Array>() {
        return Ok(Value::Bytes(bytes.to_vec()));
    }
    if Array::is_array(value) {
        return Array::from(value)
            .iter()
            .map(|item| input_value(&item, depth + 1))
            .collect::<WasmDppResult<_>>()
            .map(Value::Array);
    }
    let Some(object) = value.dyn_ref::<Object>() else {
        return match js_value_to_platform_value(value)? {
            Value::U64(_) | Value::I64(_)
                if value.as_f64().is_some() && !Number::is_safe_integer(value) =>
            {
                Err(WasmDppError::invalid_argument(
                    "a number holds no integer beyond Number.MAX_SAFE_INTEGER exactly: \
                     use a bigint",
                ))
            }
            Value::Text(_) if value.is_bigint() => Err(WasmDppError::invalid_argument(
                "a contract takes no integer beyond 128 bits",
            )),
            value => Ok(value),
        };
    };
    if let Ok(identifier) = value.to_wasm::<IdentifierWasm>("Identifier") {
        return Ok(Value::Identifier(identifier.to_slice()));
    }
    if !is_plain(object) {
        return Err(WasmDppError::invalid_argument(format!(
            "a {} is not a value a contract can take: use a plain object or an array",
            String::from(object.constructor().name())
        )));
    }
    let mut properties = vec![];
    for entry in Object::entries(object).iter() {
        let entry = Array::from(&entry);
        let value = entry.get(1);
        // A property that is not defined is one that is missing.
        if value.is_undefined() {
            continue;
        }
        let key = entry
            .get(0)
            .as_string()
            .ok_or_else(|| WasmDppError::invalid_argument("a property has no name"))?;
        properties.push((Value::Text(key), input_value(&value, depth + 1)?));
    }
    Ok(Value::Map(properties))
}

/// Whether an object is only its own properties, which a `Map`, a `Set` or a `Date` is not.
fn is_plain(object: &Object) -> bool {
    let prototype = Object::get_prototype_of(object);
    prototype.is_null() || Object::get_prototype_of(&prototype).is_null()
}
