use crate::error::{WasmDppError, WasmDppResult};
use crate::serialization::js_input_to_platform_value;
use dpp::platform_value::Value;
use js_sys::{Array, Error as JsError, Function, Map, Object, Reflect};
use std::collections::BTreeMap;
use std::convert::TryInto;
use wasm_bindgen::convert::{RefFromWasmAbi, RefMutFromWasmAbi};
use wasm_bindgen::{JsCast, JsValue};

thread_local! {
    static WASM_MODULE_BRAND: JsValue = Object::new().into();
}

/// Shared constructor identity for wrappers belonging to this WASM instance.
/// This distinguishes modules, but does not authenticate mutable pointer fields.
#[doc(hidden)]
pub fn wasm_module_brand() -> JsValue {
    WASM_MODULE_BRAND.with(Clone::clone)
}

/// Extension trait for extracting error messages from JsValue
pub trait JsValueExt {
    fn error_message(&self) -> String;
}

impl JsValueExt for JsValue {
    fn error_message(&self) -> String {
        if self.is_null() || self.is_undefined() {
            return "JavaScript error: value is null or undefined".to_string();
        }

        if let Some(js_error) = self.dyn_ref::<JsError>() {
            return js_error.message().into();
        }

        if let Some(message) = self.as_string() {
            return message;
        }

        js_sys::JSON::stringify(self)
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_else(|| "Unknown JavaScript error".to_string())
    }
}

/// Extension trait for building a js_sys::Map from an iterator
///
/// Similar to JavaScript's `new Map(entries)` constructor.
///
/// # Example
///
/// ```ignore
/// use js_sys::Map;
/// use wasm_dpp2::utils::JsMapExt;
///
/// let items = vec![("key1", 1), ("key2", 2)];
/// let map = Map::from_entries(items.into_iter().map(|(k, v)| {
///     (JsValue::from(k), JsValue::from(v))
/// }));
/// ```
pub trait JsMapExt {
    /// Create a Map from an iterator of key-value pairs.
    ///
    /// Both key and value types must implement `Into<JsValue>`.
    fn from_entries<K, V, I>(iter: I) -> Self
    where
        K: Into<JsValue>,
        V: Into<JsValue>,
        I: IntoIterator<Item = (K, V)>;
}

impl JsMapExt for Map {
    fn from_entries<K, V, I>(iter: I) -> Self
    where
        K: Into<JsValue>,
        V: Into<JsValue>,
        I: IntoIterator<Item = (K, V)>,
    {
        let map = Map::new();
        for (key, value) in iter {
            map.set(&key.into(), &value.into());
        }
        map
    }
}

/// Extension trait for converting a value a caller wrote in JavaScript to platform values:
/// a `bigint` stays an integer and a `Uint8Array` stays bytes, see
/// [`js_input_to_platform_value`].
pub trait ToSerdeJSONExt {
    fn with_serde_to_platform_value(&self) -> WasmDppResult<Value>;
    fn with_serde_to_platform_value_map(&self) -> WasmDppResult<BTreeMap<String, Value>>;
}

impl ToSerdeJSONExt for JsValue {
    fn with_serde_to_platform_value(&self) -> WasmDppResult<Value> {
        js_input_to_platform_value(self)
    }

    fn with_serde_to_platform_value_map(&self) -> WasmDppResult<BTreeMap<String, Value>> {
        self.with_serde_to_platform_value()?
            .into_btree_string_map()
            .map_err(|err| WasmDppError::invalid_argument(err.to_string()))
    }
}

/// Trait for converting JsValue to a WASM type by reading its internal pointer
pub trait IntoWasm {
    fn to_wasm<T: RefFromWasmAbi<Abi = u32>>(&self, class_name: &str) -> WasmDppResult<T::Anchor>;
}

impl IntoWasm for JsValue {
    fn to_wasm<T: RefFromWasmAbi<Abi = u32>>(&self, class_name: &str) -> WasmDppResult<T::Anchor> {
        generic_of_js_val::<T>(self, class_name)
    }
}

/// Convert a JsValue to a WASM type by reading its internal pointer
pub fn generic_of_js_val<T: RefFromWasmAbi<Abi = u32>>(
    js_value: &JsValue,
    class_name: &str,
) -> WasmDppResult<T::Anchor> {
    let ptr = wasm_ptr_of_js_val(js_value, class_name)?;
    Ok(unsafe { T::ref_from_abi(ptr) })
}

/// The internal wasm pointer of a JS object, once it is confirmed to be an
/// instance of the expected wasm class.
fn wasm_ptr_of_js_val(js_value: &JsValue, class_name: &str) -> WasmDppResult<u32> {
    if !js_value.is_object() {
        return Err(WasmDppError::invalid_argument(format!(
            "Value supplied as {} is not an object",
            class_name
        )));
    }

    let invalid_instance = || {
        WasmDppError::invalid_argument(format!(
            "JS object is not an instance of the expected WASM class '{}'",
            class_name
        ))
    };
    let read = |target: &JsValue, property: &str| {
        Reflect::get(target, &JsValue::from_str(property)).map_err(|err| {
            WasmDppError::generic(format!(
                "failed to read '{}' for WASM class '{}': {}",
                property,
                class_name,
                err.error_message()
            ))
        })
    };

    // Static metadata and prototype membership distinguish local wrapper classes
    // before an instance getter can borrow through a caller-supplied pointer.
    let constructor = read(js_value, "constructor")?;
    if !constructor.is_function() {
        return Err(invalid_instance());
    }
    let static_class_name = read(&constructor, "__struct")?.as_string();
    if static_class_name.as_deref() != Some(class_name) {
        return Err(WasmDppError::invalid_argument(format!(
            "JS object constructor name mismatch. Expected {}, provided {}.",
            class_name,
            static_class_name.as_deref().unwrap_or_default()
        )));
    }
    if read(&constructor, "__wasm_dpp_module")? != wasm_module_brand() {
        return Err(invalid_instance());
    }
    let prototype = read(&constructor, "prototype")?;
    if !prototype.is_object() {
        return Err(invalid_instance());
    }
    let is_prototype_of = read(Object::new().as_ref(), "isPrototypeOf")?
        .dyn_into::<Function>()
        .map_err(|_| invalid_instance())?;
    let matches = Reflect::apply(&is_prototype_of, &prototype, &Array::of1(js_value))
        .map_err(|err| {
            WasmDppError::generic(format!(
                "failed to check prototype membership for WASM class '{}': {}",
                class_name,
                err.error_message()
            ))
        })?
        .as_bool();
    if matches != Some(true) {
        return Err(invalid_instance());
    }

    let ctor_name = get_class_type(js_value)?;

    if ctor_name != class_name {
        return Err(WasmDppError::invalid_argument(format!(
            "JS object constructor name mismatch. Expected {}, provided {}.",
            class_name, ctor_name
        )));
    }

    let ptr = js_sys::Reflect::get(js_value, &JsValue::from_str("__wbg_ptr")).map_err(|err| {
        let message = err.error_message();
        WasmDppError::generic(format!(
            "failed to read internal pointer from JS object '{}': {}",
            class_name, message
        ))
    })?;

    let ptr = ptr
        .as_f64()
        .ok_or_else(|| WasmDppError::invalid_argument("Invalid JS object pointer"))?
        as u32;

    // wasm-bindgen writes 0 into `__wbg_ptr` when JS frees the object (or
    // moves it into wasm); dereferencing it would trap instead of erroring.
    if ptr == 0 {
        return Err(WasmDppError::invalid_argument(format!(
            "JS object '{}' has already been freed",
            class_name
        )));
    }

    Ok(ptr)
}

/// Get the `__type` property from a JsValue (used for WASM class identification)
pub fn get_class_type(value: &JsValue) -> WasmDppResult<String> {
    let class_type = js_sys::Reflect::get(value, &JsValue::from_str("__type")).map_err(|err| {
        let message = err.error_message();
        WasmDppError::generic(format!(
            "failed to read '__type' property from JS value: {}",
            message
        ))
    })?;

    Ok(class_type.as_string().unwrap_or_default())
}

/// The raw value of a property of a JS options object.
fn read_property(options: &JsValue, property_name: &str) -> WasmDppResult<JsValue> {
    js_sys::Reflect::get(options, &JsValue::from_str(property_name)).map_err(|err| {
        let message = err.error_message();
        WasmDppError::generic(format!(
            "failed to read '{}' from options: {}",
            property_name, message
        ))
    })
}

/// The value of a required property, rejected when it is undefined or null.
fn read_required_property(options: &JsValue, property_name: &str) -> WasmDppResult<JsValue> {
    let value = read_property(options, property_name)?;

    if value.is_undefined() || value.is_null() {
        return Err(WasmDppError::invalid_argument(format!(
            "'{}' is required",
            property_name
        )));
    }

    Ok(value)
}

/// Extract a required property from a JS value/object and convert it using TryFrom.
///
/// Returns `Err` if the property is undefined, null, or conversion fails.
///
/// This function works with types that implement `TryFrom<&JsValue>`.
///
/// # Example
///
/// ```ignore
/// let id: IdentifierWasm = try_from_options(&options, "id")?;
/// ```
pub fn try_from_options<T>(options: &JsValue, property_name: &str) -> WasmDppResult<T>
where
    for<'a> T: TryFrom<&'a JsValue>,
    for<'a> <T as TryFrom<&'a JsValue>>::Error: Into<WasmDppError>,
{
    let value = read_required_property(options, property_name)?;

    T::try_from(&value).map_err(Into::into)
}

/// Extract a required property from a JS value/object and convert it with a custom converter.
///
/// Returns `Err` if the property is undefined, null, or conversion fails.
///
/// Use this for primitive types (u64, etc.) that don't have TryFrom<&JsValue>.
///
/// # Example
///
/// ```ignore
/// let balance: u64 = try_from_options_with(&options, "balance", |v| {
///     try_to_u64(v, "balance")
/// })?;
/// ```
pub fn try_from_options_with<T, F>(
    options: &JsValue,
    property_name: &str,
    converter: F,
) -> WasmDppResult<T>
where
    F: FnOnce(&JsValue) -> WasmDppResult<T>,
{
    let value = read_required_property(options, property_name)?;

    converter(&value)
}

/// Borrow a required wasm-class property of a JS object mutably, so that a
/// change made through it lands on the caller's own object rather than on a
/// clone.
///
/// Returns `Err` if the property is undefined or null, or is not an instance
/// of the wasm class named `class_name`. The borrow panics, as any
/// wasm-bindgen method on the object would, if the object is already
/// borrowed: drop it before handing the object back to JS.
///
/// # Example
///
/// ```ignore
/// let mut document = try_from_options_mut::<DocumentWasm>(&options, "document", "Document")?;
/// document.set_id(id);
/// ```
pub fn try_from_options_mut<T: RefMutFromWasmAbi<Abi = u32>>(
    options: &JsValue,
    property_name: &str,
    class_name: &str,
) -> WasmDppResult<T::Anchor> {
    let value = read_required_property(options, property_name)?;

    let ptr = wasm_ptr_of_js_val(&value, class_name)?;
    Ok(unsafe { T::ref_mut_from_abi(ptr) })
}

/// Borrow mutably the wrapper behind a JS value that was already read from its options, where
/// reading the property again could give another object.
pub fn try_to_wasm_mut<T: RefMutFromWasmAbi<Abi = u32>>(
    value: &JsValue,
    class_name: &str,
) -> WasmDppResult<T::Anchor> {
    let ptr = wasm_ptr_of_js_val(value, class_name)?;
    Ok(unsafe { T::ref_mut_from_abi(ptr) })
}

/// [`try_from_options_mut`] for an optional property: `Ok(None)` when it is undefined or null.
///
/// The property is read once, so the object borrowed is the one checked, and an error reading
/// it (a throwing getter) is returned rather than taken as an absent property.
///
/// # Example
///
/// ```ignore
/// if let Some(mut signer) =
///     try_from_options_optional_mut::<PlatformAddressSignerWasm>(&options, "signer", "PlatformAddressSigner")?
/// {
///     signer.add_key(&key)?;
/// }
/// ```
pub fn try_from_options_optional_mut<T: RefMutFromWasmAbi<Abi = u32>>(
    options: &JsValue,
    property_name: &str,
    class_name: &str,
) -> WasmDppResult<Option<T::Anchor>> {
    let value = read_property(options, property_name)?;
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }

    let ptr = wasm_ptr_of_js_val(&value, class_name)?;
    Ok(Some(unsafe { T::ref_mut_from_abi(ptr) }))
}

/// Extract an optional property from a JS object and convert it using TryFrom.
///
/// Returns `Ok(None)` if the property is undefined or null.
/// Returns `Ok(Some(T))` if the property exists and conversion succeeds.
/// Returns `Err` if the property exists but conversion fails.
///
/// This function works with types that implement `TryFrom<&JsValue>`.
///
/// # Example
///
/// ```ignore
/// let id: Option<IdentifierWasm> = try_from_options_optional(&options, "id")?;
/// ```
pub fn try_from_options_optional<T>(
    options: &JsValue,
    property_name: &str,
) -> WasmDppResult<Option<T>>
where
    for<'a> T: TryFrom<&'a JsValue>,
    for<'a> <T as TryFrom<&'a JsValue>>::Error: Into<WasmDppError>,
{
    let value = read_property(options, property_name)?;

    if value.is_undefined() || value.is_null() {
        Ok(None)
    } else {
        T::try_from(&value).map(Some).map_err(Into::into)
    }
}

/// Extract an optional property from a JS object and convert it with a custom converter.
///
/// Returns `Ok(None)` if the property is undefined or null.
/// Returns `Ok(Some(T))` if the property exists and conversion succeeds.
/// Returns `Err` if the property exists but conversion fails.
///
/// Use this for primitive types (u64, etc.) that don't have TryFrom<&JsValue>.
///
/// # Example
///
/// ```ignore
/// let balance: Option<u64> = try_from_options_optional_with(&options, "balance", |v| {
///     try_to_u64(v, "balance")
/// })?;
/// ```
pub fn try_from_options_optional_with<T, F>(
    options: &JsValue,
    property_name: &str,
    converter: F,
) -> WasmDppResult<Option<T>>
where
    F: FnOnce(&JsValue) -> WasmDppResult<T>,
{
    let value = read_property(options, property_name)?;

    if value.is_undefined() || value.is_null() {
        Ok(None)
    } else {
        converter(&value).map(Some)
    }
}

/// Convert a JS value to u64 with validation.
///
/// Accepts:
/// - BigInt: Native JavaScript BigInt values
/// - Number: JavaScript numbers (note: precision loss for values > 2^53-1)
/// - String: Numeric strings (useful for JSON serialization of large numbers)
///
/// This flexibility is needed because JSON doesn't support BigInt natively.
/// Large numbers may be serialized as strings to preserve precision.
///
/// Takes `&JsValue` to allow Deref coercion from `js_sys::BigInt` and `js_sys::Number`.
pub fn try_to_u64(value: &JsValue, field_name: &str) -> WasmDppResult<u64> {
    if value.is_bigint() {
        let bigint = js_sys::BigInt::new(value).map_err(|_| {
            WasmDppError::invalid_argument(format!("'{}' is not a valid BigInt", field_name))
        })?;
        bigint.try_into().map_err(|_| {
            WasmDppError::invalid_argument(format!(
                "'{}' BigInt value is out of u64 range",
                field_name
            ))
        })
    } else if let Some(num) = value.as_f64() {
        if num.is_nan() || num.is_infinite() {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be a finite number, got {}",
                field_name,
                if num.is_nan() { "NaN" } else { "Infinity" }
            )));
        }
        if num.fract() != 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be an integer, got {}",
                field_name, num
            )));
        }
        if num < 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be non-negative, got {}",
                field_name, num
            )));
        }
        if num > u64::MAX as f64 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be at most {}, got {}",
                field_name,
                u64::MAX,
                num
            )));
        }
        Ok(num as u64)
    } else if let Some(s) = value.as_string() {
        s.parse::<u64>().map_err(|_| {
            WasmDppError::invalid_argument(format!(
                "'{}' string value '{}' is not a valid u64",
                field_name, s
            ))
        })
    } else {
        Err(WasmDppError::invalid_argument(format!(
            "'{}' must be a BigInt, number, or numeric string",
            field_name
        )))
    }
}

/// Set `key` on `object` as an own data property (writable, enumerable,
/// configurable), so a key named like an inherited accessor (`__proto__`) is a
/// key of the object, not a call to the accessor, as a plain `Reflect::set`
/// would make it.
pub fn define_own_property(object: &Object, key: &str, value: JsValue) -> WasmDppResult<()> {
    let descriptor = Object::new();
    for (flag, flag_value) in [
        ("value", value),
        ("writable", JsValue::TRUE),
        ("enumerable", JsValue::TRUE),
        ("configurable", JsValue::TRUE),
    ] {
        js_sys::Reflect::set(&descriptor, &JsValue::from_str(flag), &flag_value).map_err(|_| {
            WasmDppError::serialization(format!("failed to describe property `{key}`"))
        })?;
    }
    js_sys::Reflect::define_property(object, &JsValue::from_str(key), &descriptor)
        .map_err(|_| WasmDppError::serialization(format!("failed to set property `{key}`")))?;
    Ok(())
}

/// Convert a JS value to Object with validation.
///
/// Uses `dyn_into()` to safely convert, returning an error if the value is not an object.
/// Accepts any type that implements `Into<JsValue>` for flexibility.
pub fn try_to_object(value: impl Into<JsValue>, field_name: &str) -> WasmDppResult<Object> {
    value
        .into()
        .dyn_into()
        .map_err(|_| WasmDppError::invalid_argument(format!("'{}' must be an object", field_name)))
}

/// Convert a JS value to Array with validation.
///
/// Validates that the value is an array using `Array::is_array()`.
/// Returns an error if the value is not an array.
pub fn try_to_array(value: &JsValue, field_name: &str) -> WasmDppResult<js_sys::Array> {
    if !js_sys::Array::is_array(value) {
        return Err(WasmDppError::invalid_argument(format!(
            "'{}' must be an array",
            field_name
        )));
    }
    Ok(js_sys::Array::from(value))
}

/// Convert a JS array to a Vec of Rust types via WASM wrappers.
///
/// This generic function converts a JavaScript array where each element can be converted
/// to a WASM wrapper type `W`, which is then converted to the final Rust type `T`.
///
/// # Type Parameters
///
/// - `W`: The WASM wrapper type that implements `TryFrom<JsValue>`
/// - `T`: The final Rust type that implements `From<W>`
/// - `A`: The array input type that implements `Into<JsValue>`
///
/// # Example
///
/// ```ignore
/// // Convert JS array of identifiers to Vec<Identifier>
/// let identifiers: Vec<Identifier> = try_to_vec::<IdentifierWasm, _, _>(
///     js_array, "identifiers", "identifier"
/// )?;
/// ```
pub fn try_to_vec<W, T, A>(array: A, field_name: &str, type_name: &str) -> WasmDppResult<Vec<T>>
where
    A: Into<JsValue>,
    W: TryFrom<JsValue, Error = WasmDppError>,
    T: From<W>,
{
    let array_value: JsValue = array.into();
    let js_array = try_to_array(&array_value, field_name)?;
    js_array
        .iter()
        .map(|v| {
            W::try_from(v).map(T::from).map_err(|err| {
                WasmDppError::invalid_argument(format!("Invalid {}: {}", type_name, err))
            })
        })
        .collect()
}

/// Convert a JS value to Map with validation.
///
/// Uses `dyn_into()` to safely convert, returning an error if the value is not a Map.
/// This is preferred over `Map::from()` which unsafely casts any JsValue without validation.
/// Accepts any type that implements `Into<JsValue>` for flexibility.
pub fn try_to_map(value: impl Into<JsValue>, field_name: &str) -> WasmDppResult<js_sys::Map> {
    value
        .into()
        .dyn_into()
        .map_err(|_| WasmDppError::invalid_argument(format!("'{}' must be a Map", field_name)))
}

/// Convert a JS value to a String.
///
/// Uses `JsValue::as_string()` to extract the string value.
/// Returns an error if the value is not a string.
///
/// Takes `&JsValue` to allow Deref coercion from js_sys types.
pub fn try_to_string(value: &JsValue, field_name: &str) -> WasmDppResult<String> {
    value
        .as_string()
        .ok_or_else(|| WasmDppError::invalid_argument(format!("'{}' must be a string", field_name)))
}

/// Convert a JS value to bytes (Vec<u8>) with type validation.
///
/// Validates that the value is a Uint8Array using `dyn_into()`.
/// Returns an error if the value is not a Uint8Array.
/// Accepts any type that implements `Into<JsValue>` for flexibility.
pub fn try_to_bytes(value: impl Into<JsValue>, field_name: &str) -> WasmDppResult<Vec<u8>> {
    let array: js_sys::Uint8Array = value.into().dyn_into().map_err(|_| {
        WasmDppError::invalid_argument(format!("'{}' must be a Uint8Array", field_name))
    })?;
    Ok(array.to_vec())
}

/// Convert a JS value to a fixed-size byte array with type and length validation.
///
/// Validates that:
/// - The value is a Uint8Array
/// - The length is exactly N bytes
///
/// Accepts any type that implements `Into<JsValue>` for flexibility.
pub fn try_to_fixed_bytes<const N: usize>(
    value: impl Into<JsValue>,
    field_name: &str,
) -> WasmDppResult<[u8; N]> {
    let bytes = try_to_bytes(value, field_name)?;
    try_vec_to_fixed_bytes(bytes, field_name)
}

/// Convert an already-extracted `Vec<u8>` into a fixed-size `[u8; N]`, returning
/// a uniform error when the length doesn't match.
///
/// Use this whenever you already hold the bytes (after `try_to_bytes`, after a
/// hex/base64 decode, after pulling them out of an inner DPP type, etc.) and
/// need the fixed-size array form.
pub fn try_vec_to_fixed_bytes<const N: usize>(
    bytes: Vec<u8>,
    field_name: &str,
) -> WasmDppResult<[u8; N]> {
    bytes.try_into().map_err(|original: Vec<u8>| {
        WasmDppError::invalid_argument(format!(
            "{} must be exactly {} bytes, got {}",
            field_name,
            N,
            original.len()
        ))
    })
}

/// Reject byte-string fields whose length exceeds a sane upper bound, before
/// they flow into downstream code. Lets us short-circuit DoS-shaped inputs
/// (e.g. `serde_wasm_bindgen` happily accepting any iterable of u8s and
/// allocating before any structural check runs).
pub fn check_max_len(bytes: &[u8], max: usize, field_name: &str) -> WasmDppResult<()> {
    if bytes.len() > max {
        return Err(WasmDppError::invalid_argument(format!(
            "{} must be at most {} bytes, got {}",
            field_name,
            max,
            bytes.len()
        )));
    }
    Ok(())
}

/// Convert a JS value to u32 with validation.
///
/// Validates that the value is:
/// - A finite number (not NaN or Infinity)
/// - An integer (no fractional part)
/// - Non-negative
/// - Within u32 range (0..=4294967295)
///
/// Takes `&JsValue` to allow Deref coercion from `js_sys::Number`.
pub fn try_to_u32(value: &JsValue, field_name: &str) -> WasmDppResult<u32> {
    if let Some(num) = value.as_f64() {
        if num.is_nan() || num.is_infinite() {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be a finite number, got {}",
                field_name,
                if num.is_nan() { "NaN" } else { "Infinity" }
            )));
        }

        if num.fract() != 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be an integer, got {}",
                field_name, num
            )));
        }

        if num < 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be non-negative, got {}",
                field_name, num
            )));
        }

        if num > u32::MAX as f64 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be at most {}, got {}",
                field_name,
                u32::MAX,
                num
            )));
        }

        Ok(num as u32)
    } else if let Some(s) = value.as_string() {
        s.parse::<u32>().map_err(|_| {
            WasmDppError::invalid_argument(format!(
                "'{}' string value '{}' is not a valid u32",
                field_name, s
            ))
        })
    } else {
        Err(WasmDppError::invalid_argument(format!(
            "'{}' must be a number or numeric string",
            field_name
        )))
    }
}

/// Convert a JS value to u8 with validation.
///
/// Validates that the value is:
/// - A finite number (not NaN or Infinity)
/// - An integer (no fractional part)
/// - Non-negative
/// - Within u8 range (0..=255)
///
/// Takes `&JsValue` to allow Deref coercion from `js_sys::Number`.
pub fn try_to_u8(value: &JsValue, field_name: &str) -> WasmDppResult<u8> {
    if let Some(num) = value.as_f64() {
        if num.is_nan() || num.is_infinite() {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be a finite number, got {}",
                field_name,
                if num.is_nan() { "NaN" } else { "Infinity" }
            )));
        }

        if num.fract() != 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be an integer, got {}",
                field_name, num
            )));
        }

        if num < 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be non-negative, got {}",
                field_name, num
            )));
        }

        if num > u8::MAX as f64 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be at most {}, got {}",
                field_name,
                u8::MAX,
                num
            )));
        }

        Ok(num as u8)
    } else if let Some(s) = value.as_string() {
        s.parse::<u8>().map_err(|_| {
            WasmDppError::invalid_argument(format!(
                "'{}' string value '{}' is not a valid u8",
                field_name, s
            ))
        })
    } else {
        Err(WasmDppError::invalid_argument(format!(
            "'{}' must be a number or numeric string",
            field_name
        )))
    }
}

/// Convert a JS value to u16 with validation.
///
/// Validates that the value is:
/// - A finite number (not NaN or Infinity)
/// - An integer (no fractional part)
/// - Non-negative
/// - Within u16 range (0..=65535)
///
/// Takes `&JsValue` to allow Deref coercion from `js_sys::Number`.
pub fn try_to_u16(value: &JsValue, field_name: &str) -> WasmDppResult<u16> {
    if let Some(num) = value.as_f64() {
        if num.is_nan() || num.is_infinite() {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be a finite number, got {}",
                field_name,
                if num.is_nan() { "NaN" } else { "Infinity" }
            )));
        }

        if num.fract() != 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be an integer, got {}",
                field_name, num
            )));
        }

        if num < 0.0 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be non-negative, got {}",
                field_name, num
            )));
        }

        if num > u16::MAX as f64 {
            return Err(WasmDppError::invalid_argument(format!(
                "'{}' must be at most {}, got {}",
                field_name,
                u16::MAX,
                num
            )));
        }

        Ok(num as u16)
    } else if let Some(s) = value.as_string() {
        s.parse::<u16>().map_err(|_| {
            WasmDppError::invalid_argument(format!(
                "'{}' string value '{}' is not a valid u16",
                field_name, s
            ))
        })
    } else {
        Err(WasmDppError::invalid_argument(format!(
            "'{}' must be a number or numeric string",
            field_name
        )))
    }
}

/// Macro to implement `TryFrom<&JsValue>` for WASM wrapper types using `IntoWasm`.
///
/// This is for complex types that can only be instantiated from their WASM class objects
/// (not from strings, numbers, or bytes). The implementation reads the internal `__wbg_ptr`
/// from the JavaScript object.
///
/// # Usage
///
/// ```ignore
/// impl_try_from_js_value!(DocumentWasm, "Document");
/// impl_try_from_js_value!(DataContractWasm, "DataContract");
/// ```
#[macro_export]
macro_rules! impl_try_from_js_value {
    ($wrapper:ty, $type_name:expr) => {
        impl TryFrom<&wasm_bindgen::JsValue> for $wrapper {
            type Error = $crate::error::WasmDppError;

            fn try_from(value: &wasm_bindgen::JsValue) -> Result<Self, Self::Error> {
                $crate::utils::IntoWasm::to_wasm::<$wrapper>(value, $type_name)
                    .map(|boxed| (*boxed).clone())
            }
        }
    };
}

/// Macro to implement `__type` and `__struct` getters for WASM type identification.
///
/// These getters are used by `get_class_type()` and `to_wasm()` to verify that a JsValue
/// is the expected WASM class before extracting its internal pointer. This is necessary
/// because wasm-bindgen doesn't support `instanceof` or `JsCast` for exported structs.
///
/// Using explicit `__type` properties instead of `constructor.name` ensures the type
/// identification works correctly even when the code is bundled and minified by consumers.
///
/// # Usage
///
/// ```ignore
/// impl_wasm_type_info!(IdentifierWasm, Identifier);
/// impl_wasm_type_info!(DataContractWasm, DataContract);
/// ```
///
/// This generates:
/// ```ignore
/// #[wasm_bindgen(js_class = Identifier)]
/// impl IdentifierWasm {
///     #[wasm_bindgen(getter = __type)]
///     pub fn type_name(&self) -> String { "Identifier".to_string() }
///
///     #[wasm_bindgen(getter = __struct)]
///     pub fn struct_name() -> String { "Identifier".to_string() }
/// }
/// ```
#[macro_export]
macro_rules! impl_wasm_type_info {
    ($wrapper:ty, $js_class:ident) => {
        #[wasm_bindgen::prelude::wasm_bindgen(js_class = $js_class)]
        impl $wrapper {
            #[wasm_bindgen::prelude::wasm_bindgen(getter = __type)]
            pub fn type_name(&self) -> String {
                stringify!($js_class).to_string()
            }

            #[wasm_bindgen::prelude::wasm_bindgen(getter = __struct)]
            pub fn struct_name() -> String {
                stringify!($js_class).to_string()
            }

            #[wasm_bindgen::prelude::wasm_bindgen(getter = __wasm_dpp_module, skip_typescript)]
            pub fn module_brand() -> wasm_bindgen::JsValue {
                $crate::utils::wasm_module_brand()
            }
        }
    };
}

/// Macro to implement `try_from_options` static methods for WASM wrapper types.
///
/// This adds static methods for extracting values from JS option objects.
/// The type must already implement `TryFrom<&JsValue>`.
///
/// # Usage
///
/// ```ignore
/// impl_try_from_options!(IdentityWasm);
/// ```
///
/// This generates:
/// ```ignore
/// impl IdentityWasm {
///     pub fn try_from_options(options: &JsValue, field_name: &str) -> WasmDppResult<Self> { ... }
///     pub fn try_from_optional_options(options: &JsValue, field_name: &str) -> WasmDppResult<Option<Self>> { ... }
/// }
/// ```
#[macro_export]
macro_rules! impl_try_from_options {
    ($wrapper:ty) => {
        impl $wrapper {
            /// Extract this type from a JS options object by field name.
            ///
            /// Returns `Err` if the property is missing, null, or conversion fails.
            pub fn try_from_options(
                options: &wasm_bindgen::JsValue,
                field_name: &str,
            ) -> $crate::error::WasmDppResult<Self> {
                $crate::utils::try_from_options(options, field_name)
            }

            /// Extract this type from a JS options object by field name, returning None if missing.
            ///
            /// Returns `Ok(None)` if the property is undefined or null.
            /// Returns `Ok(Some(T))` if the property exists and conversion succeeds.
            /// Returns `Err` if the property exists but conversion fails.
            pub fn try_from_optional_options(
                options: &wasm_bindgen::JsValue,
                field_name: &str,
            ) -> $crate::error::WasmDppResult<Option<Self>> {
                $crate::utils::try_from_options_optional(options, field_name)
            }
        }
    };
}

/// Macro to implement `From` traits for wasm-bindgen extern types.
///
/// This macro helps convert Rust/WASM types to JavaScript extern types,
/// which are typically used for union type returns in wasm-bindgen.
///
/// # Usage
///
/// Basic form - implements `From<JsValue>` for the extern type:
/// ```ignore
/// impl_from_for_extern_type!(MyExternTypeJs);
/// ```
///
/// With source types - implements `From` for each source type:
/// ```ignore
/// impl_from_for_extern_type!(MyExternTypeJs, MyWasmType1, MyWasmType2);
/// ```
///
/// Combined form - implements both `From<JsValue>` and `From` for source types:
/// ```ignore
/// impl_from_for_extern_type!(MyExternTypeJs; MyWasmType1, MyWasmType2);
/// ```
#[macro_export]
macro_rules! impl_from_for_extern_type {
    // Just the extern type - implements From<JsValue>
    ($extern_type:ty) => {
        impl From<wasm_bindgen::JsValue> for $extern_type {
            fn from(value: wasm_bindgen::JsValue) -> Self {
                wasm_bindgen::JsCast::unchecked_into(value)
            }
        }
    };

    // Extern type with source types (comma-separated) - implements From for each source only
    ($extern_type:ty, $($source_type:ty),+ $(,)?) => {
        $(
            impl From<$source_type> for $extern_type {
                fn from(value: $source_type) -> Self {
                    let js_value: wasm_bindgen::JsValue = value.into();
                    wasm_bindgen::JsCast::unchecked_into(js_value)
                }
            }
        )+
    };

    // Combined form (semicolon-separated) - implements From<JsValue> AND From for source types
    ($extern_type:ty; $($source_type:ty),+ $(,)?) => {
        impl From<wasm_bindgen::JsValue> for $extern_type {
            fn from(value: wasm_bindgen::JsValue) -> Self {
                wasm_bindgen::JsCast::unchecked_into(value)
            }
        }

        $(
            impl From<$source_type> for $extern_type {
                fn from(value: $source_type) -> Self {
                    let js_value: wasm_bindgen::JsValue = value.into();
                    wasm_bindgen::JsCast::unchecked_into(js_value)
                }
            }
        )+
    };
}
