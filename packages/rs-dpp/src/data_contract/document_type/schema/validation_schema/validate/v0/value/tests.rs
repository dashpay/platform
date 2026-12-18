//! The walk over platform values gives the result the walk over their JSON gives: the same
//! verdict and the same error, for every way a document can hold a value.

use super::*;
use crate::consensus::basic::value_error::ValueError;
use crate::data_contract::document_type::schema::validation_schema::tests::{
    generated_schema, generated_values, Cases,
};
use crate::data_contract::document_type::schema::validation_schema::ValidationSchema;
use serde_json::Map as JsonMap;
use std::collections::BTreeMap;
use std::time::Instant;

/// The native validator of `root`, a document schema.
fn validator_of(root: &JsonValue) -> DocumentSchemaValidator {
    let schema = ValidationSchema::try_from_root(&Value::from(root.clone()))
        .expect("expected the schema to build");
    DocumentSchemaValidator::new(schema).expect("expected the patterns to compile")
}

/// A document schema whose one property, `value`, has `schema`.
fn with_value(schema: &JsonValue) -> JsonValue {
    json!({ "type": "object", "properties": { "value": schema } })
}

/// A document whose one property, `value`, holds `value`.
fn document_of(value: Value) -> Value {
    Value::Map(vec![(Value::Text("value".to_string()), value)])
}

const LISTING: Option<EnumViolationListing> = Some(EnumViolationListing {
    max_values: 4,
    max_bytes: 24,
});

/// The result of checking `value` as document validation checked it before the walk over
/// platform values: converted to JSON, refused with the error of the conversion where it
/// has no JSON form, and the JSON checked.
fn through_json(
    validator: &DocumentSchemaValidator,
    value: &Value,
    max_value_depth: Option<usize>,
    enum_listing: Option<EnumViolationListing>,
) -> String {
    let result = match value.clone().try_into_validating_json() {
        Ok(json) => validator.validate(&json, max_value_depth, enum_listing),
        Err(error) => Ok(Some(ConsensusError::BasicError(BasicError::ValueError(
            ValueError::from(error),
        )))),
    };
    format!("{result:?}")
}

/// The result of checking `value` as the platform values it is.
fn as_values(
    validator: &DocumentSchemaValidator,
    value: &Value,
    max_value_depth: Option<usize>,
    enum_listing: Option<EnumViolationListing>,
) -> String {
    format!(
        "{:?}",
        validator.validate_value(value, max_value_depth, enum_listing)
    )
}

/// Asserts the two checks give `value` the same result, and returns it.
fn agreed(validator: &DocumentSchemaValidator, value: &Value, context: &str) -> String {
    let mut result = String::new();
    for (max_value_depth, enum_listing) in [(None, None), (Some(4), LISTING), (Some(1), None)] {
        let expected = through_json(validator, value, max_value_depth, enum_listing);
        assert_eq!(
            as_values(validator, value, max_value_depth, enum_listing),
            expected,
            "{context}: {value:?} (depth {max_value_depth:?})"
        );
        if max_value_depth.is_none() {
            result = expected;
        }
    }
    result
}

/// An integer as one of the platform values that hold it, chosen by `cases`.
fn integer_spelling(integer: i128, cases: &mut Cases) -> Value {
    let mut spellings = vec![Value::I128(integer)];
    if let Ok(integer) = u128::try_from(integer) {
        spellings.push(Value::U128(integer));
    }
    if let Ok(integer) = u64::try_from(integer) {
        spellings.push(Value::U64(integer));
    }
    if let Ok(integer) = u32::try_from(integer) {
        spellings.push(Value::U32(integer));
    }
    if let Ok(integer) = u16::try_from(integer) {
        spellings.push(Value::U16(integer));
    }
    if let Ok(integer) = u8::try_from(integer) {
        spellings.push(Value::U8(integer));
    }
    if let Ok(integer) = i64::try_from(integer) {
        spellings.push(Value::I64(integer));
    }
    if let Ok(integer) = i32::try_from(integer) {
        spellings.push(Value::I32(integer));
    }
    if let Ok(integer) = i16::try_from(integer) {
        spellings.push(Value::I16(integer));
    }
    if let Ok(integer) = i8::try_from(integer) {
        spellings.push(Value::I8(integer));
    }
    spellings.swap_remove(cases.below(spellings.len()))
}

/// Bytes as one of the platform values that hold them, chosen by `cases`.
fn bytes_spelling(bytes: Vec<u8>, cases: &mut Cases) -> Value {
    let mut spellings = vec![Value::Bytes(bytes.clone())];
    if let Ok(bytes) = <[u8; 20]>::try_from(bytes.as_slice()) {
        spellings.push(Value::Bytes20(bytes));
    }
    if let Ok(bytes) = <[u8; 32]>::try_from(bytes.as_slice()) {
        spellings.push(Value::Bytes32(bytes));
        spellings.push(Value::Identifier(bytes));
    }
    if let Ok(bytes) = <[u8; 36]>::try_from(bytes.as_slice()) {
        spellings.push(Value::Bytes36(bytes));
    }
    spellings.swap_remove(cases.below(spellings.len()))
}

/// A platform value that converts to `json`, one of the ways a document can hold it, chosen
/// by `cases`: an integer in any integer kind it fits, an array of bytes as bytes of any
/// kind or as a list, and a map holding its entries in the order of the object.
fn spelling(json: &JsonValue, cases: &mut Cases) -> Value {
    match json {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(value) => Value::Bool(*value),
        JsonValue::String(text) => Value::Text(text.clone()),
        JsonValue::Number(number) => {
            if let Some(integer) = number.as_u64() {
                integer_spelling(i128::from(integer), cases)
            } else if let Some(integer) = number.as_i64() {
                integer_spelling(i128::from(integer), cases)
            } else {
                Value::Float(number.as_f64().expect("expected a float"))
            }
        }
        JsonValue::Array(items) => {
            let bytes: Option<Vec<u8>> = items
                .iter()
                .map(|item| item.as_u64().and_then(|byte| u8::try_from(byte).ok()))
                .collect();
            match bytes {
                Some(bytes) if cases.below(2) == 0 => bytes_spelling(bytes, cases),
                _ => Value::Array(items.iter().map(|item| spelling(item, cases)).collect()),
            }
        }
        JsonValue::Object(map) => Value::Map(
            map.iter()
                .map(|(name, value)| (Value::Text(name.clone()), spelling(value, cases)))
                .collect(),
        ),
    }
}

/// `schema` with some of its `"type": "integer"` naming an integer type instead, at any
/// depth, chosen by `cases`.
fn naming_integer_types(schema: &mut JsonValue, cases: &mut Cases) {
    const NAMES: [&str; 8] = ["u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64"];
    match schema {
        JsonValue::Object(map) => {
            if map.get("type") == Some(&json!("integer")) && cases.below(2) == 0 {
                map.insert("type".to_string(), json!(NAMES[cases.below(NAMES.len())]));
            }
            for (key, member) in map.iter_mut() {
                // What a keyword compares a value with is no schema
                if !matches!(key.as_str(), "enum" | "const" | "examples" | "default") {
                    naming_integer_types(member, cases);
                }
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                naming_integer_types(item, cases);
            }
        }
        _ => {}
    }
}

/// Values beside the generated ones: integers at the edges of the integer types, floats
/// that are whole, byte arrays of every fixed length, a long list, and objects of many
/// entries and of the same entries in another order.
fn further_values() -> Vec<JsonValue> {
    let bytes = |length: u8| -> JsonValue { (0..length).collect::<Vec<u8>>().into() };
    let many: JsonMap<String, JsonValue> = (0..12).map(|n| (format!("k{n}"), json!(n))).collect();
    vec![
        json!(u64::MAX),
        json!(i64::MIN),
        json!(i64::MAX),
        json!(u32::MAX),
        json!(65_536),
        json!(-129),
        json!(-128),
        json!(127),
        json!(9_007_199_254_740_993_u64),
        json!(5.0),
        json!(-0.0),
        json!(1e300),
        bytes(20),
        bytes(32),
        bytes(36),
        json!([7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7]),
        json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 1.0]),
        json!([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 16.0]),
        json!([0.0, -0.0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]),
        json!([{ "a": 1, "b": 2 }, { "b": 2, "a": 1 }]),
        json!([
            { "a": 1, "b": 2 },
            { "b": 2, "a": 1 },
            3,
            4,
            5,
            6,
            7,
            8,
            9,
            10,
            11,
            12,
            13,
            14,
            15,
            16,
            17
        ]),
        json!([[1, 2], [1, 2.0]]),
        json!({ "a": { "a": [300, -1] }, "b": [[1], [1.5]] }),
        JsonValue::Object(many),
    ]
}

/// Generated schemas, some of their integers naming a type, and every way a document can
/// hold each generated value: the walk over platform values gives each the result the walk
/// over its JSON gives, whatever the depth limit and the listing of an `enum`.
#[test]
fn should_give_a_value_the_result_its_json_gets_on_generated_schemas() {
    let values = generated_values();
    let documents: Vec<JsonValue> = values
        .iter()
        .chain(&further_values())
        .map(|value| json!({ "value": value }))
        .chain([json!({})])
        .collect();

    let mut cases = Cases(0x0dd5_eed5_1234_abcd);
    let (mut schemas, mut accepted) = (0, 0);
    let mut refused: BTreeMap<String, usize> = BTreeMap::new();
    for case in 0..800 {
        let definitions = cases.below(3);
        let defs: JsonMap<String, JsonValue> = (0..definitions)
            .map(|index| {
                (
                    format!("d{index}"),
                    generated_schema(&mut cases, &values, 2, index),
                )
            })
            .collect();
        let mut root = with_value(&generated_schema(&mut cases, &values, 2, definitions));
        if definitions > 0 {
            root["$defs"] = JsonValue::Object(defs);
        }
        naming_integer_types(&mut root, &mut cases);
        let Ok(schema) = ValidationSchema::try_from_root(&Value::from(root.clone())) else {
            continue;
        };
        let validator = DocumentSchemaValidator::new(schema).expect("expected the patterns");
        schemas += 1;
        for document in &documents {
            for _ in 0..3 {
                let value = spelling(document, &mut cases);
                let result = agreed(&validator, &value, &format!("case {case} under {root}"));
                match result.split_once("keyword: \"") {
                    None => accepted += 1,
                    Some((_, rest)) => {
                        let keyword = rest.split('"').next().unwrap_or_default();
                        *refused.entry(keyword.to_string()).or_default() += 1;
                    }
                }
            }
        }
    }
    assert!(schemas >= 600, "{schemas} schemas built");
    assert!(accepted > 10_000, "{accepted} accepted");
    // A violation of every keyword the walk reports was compared
    for keyword in [
        "type",
        "enum",
        "const",
        "additionalProperties",
        "required",
        "minProperties",
        "maxProperties",
        "contains",
        "minItems",
        "maxItems",
        "uniqueItems",
        "minLength",
        "maxLength",
        "pattern",
        "format",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
    ] {
        assert!(
            refused.get(keyword).is_some_and(|count| *count >= 20),
            "{keyword}: {refused:?}"
        );
    }
}

/// A value with no JSON form is refused with the error of the conversion, whatever else the
/// document breaks and wherever the value stands, a place the schema never reads included.
#[test]
fn should_refuse_a_value_with_no_json_form_with_the_error_of_the_conversion() {
    let validator = validator_of(&json!({
        "type": "object",
        "properties": { "value": { "type": "string", "maxLength": 1 } },
        "required": ["missing"],
    }));
    let text = |text: &str| Value::Text(text.to_string());
    for (unreadable, error) in [
        (
            Value::U128(u128::from(u64::MAX) + 1),
            "integer out of bounds",
        ),
        (
            Value::I128(i128::from(i64::MAX) + 1),
            "integer out of bounds",
        ),
        (
            Value::I128(i128::from(i64::MIN) - 1),
            "integer out of bounds",
        ),
        (Value::Float(f64::NAN), "non-finite float"),
        (Value::Float(f64::NEG_INFINITY), "non-finite float"),
        (Value::EnumU8(vec![1]), "EnumU8"),
        (Value::EnumString(vec!["a".to_string()]), "EnumString"),
    ] {
        for value in [
            document_of(unreadable.clone()),
            Value::Map(vec![
                (text("value"), text("too long")),
                (text("other"), Value::Array(vec![unreadable.clone()])),
            ]),
            Value::Map(vec![(
                text("other"),
                Value::Map(vec![(text("deep"), unreadable.clone())]),
            )]),
        ] {
            let result = agreed(&validator, &value, "no JSON form");
            assert!(
                result.contains("ValueError") && result.contains(error),
                "{result}"
            );
        }
    }
    // A key that is not text
    let value = Value::Map(vec![(Value::U8(1), text("a"))]);
    let result = agreed(&validator, &value, "a key that is not text");
    assert!(result.contains("value is not a string"), "{result}");

    // The same integers inside 64 bits are read as the integers they are
    let validator = validator_of(&with_value(&json!({ "type": "u64" })));
    for value in [
        Value::U128(u128::from(u64::MAX)),
        Value::I128(i128::from(i64::MAX)),
        Value::I128(0),
    ] {
        assert!(agreed(&validator, &document_of(value), "inside 64 bits").contains("Ok(None)"));
    }
    let below_zero = agreed(
        &validator,
        &document_of(Value::I128(i128::from(i64::MIN))),
        "below zero",
    );
    assert!(
        below_zero.contains("is not of type \\\"u64\\\""),
        "{below_zero}"
    );
}

/// A named integer type takes an integer inside its range in any integer kind, and no
/// float, whole or not; `integer` takes a whole float too.
#[test]
fn should_hold_an_integer_of_any_kind_to_the_named_type() {
    let validator = validator_of(&with_value(&json!({ "type": "u8" })));
    for value in [
        Value::U8(200),
        Value::U64(200),
        Value::I64(200),
        Value::U128(200),
        Value::I128(200),
        Value::I16(0),
    ] {
        assert!(agreed(&validator, &document_of(value), "inside").contains("Ok(None)"));
    }
    for value in [
        Value::U64(256),
        Value::I8(-1),
        Value::I128(-1),
        Value::Float(5.0),
        Value::Float(5.5),
        Value::Text("5".to_string()),
        Value::Bytes(vec![5]),
    ] {
        let result = agreed(&validator, &document_of(value), "outside");
        assert!(result.contains("keyword: \"type\""), "{result}");
    }
    let validator = validator_of(&with_value(&json!({ "type": "integer" })));
    assert!(agreed(&validator, &document_of(Value::Float(5.0)), "whole").contains("Ok(None)"));
    assert!(agreed(&validator, &document_of(Value::Float(5.5)), "fraction").contains("\"type\""));
}

/// Numbers, text and lists are compared as the JSON they convert to: a number with `const`
/// within the smallest step of a float, with `enum` by value whatever its kind, a text's
/// length by its characters, and the elements of a list pairwise up to fifteen of them and
/// by their JSON value past that, where `1` and `1.0` differ.
#[test]
fn should_compare_numbers_text_and_lists_as_their_json() {
    let list = |length: u64, last: JsonValue| -> JsonValue {
        let mut items: Vec<JsonValue> = (1..length).map(|n| json!(n)).collect();
        items.push(last);
        items.into()
    };
    let values = [
        json!(0),
        json!(0.0),
        json!(-0.0),
        json!(1e-17),
        json!(-1e-17),
        json!(1),
        json!(1.0),
        json!(1.000_000_000_000_000_2),
        json!(1.5),
        json!(3),
        json!(2.5),
        json!(9_007_199_254_740_993_u64),
        json!(9_007_199_254_740_992.0),
        json!(""),
        json!("é"),
        json!("éé"),
        json!("日本語"),
        json!("ab"),
        list(15, json!(1.0)),
        list(16, json!(1.0)),
        list(17, json!(1.0)),
        list(15, json!(15)),
        list(16, json!(16)),
        json!([0.0, -0.0]),
        json!([[1, 2], [1.0, 2]]),
        json!([{ "a": 1 }, { "a": 1.0 }]),
        // The same values under other names
        json!([{ "a": 1 }, { "b": 1 }]),
        json!({ "a": 1 }),
        json!({ "b": 1 }),
    ];
    let schemas = [
        json!({ "const": 0 }),
        json!({ "const": 1 }),
        json!({ "const": 1.5 }),
        json!({ "const": "é" }),
        json!({ "const": [1, 2] }),
        json!({ "enum": [0, 2.5, "éé", [0, 0]] }),
        json!({ "enum": [1.0, 9_007_199_254_740_992_u64] }),
        json!({ "enum": [{ "a": 1 }, [{ "a": 1 }, { "a": 1 }]] }),
        json!({ "enum": (0..40).map(|n| json!(n)).chain([json!(1.5), json!("é")]).collect::<Vec<_>>() }),
        json!({ "minLength": 2 }),
        json!({ "maxLength": 2 }),
        json!({ "minLength": 3, "maxLength": 3 }),
        json!({ "multipleOf": 0.5 }),
        json!({ "multipleOf": 3 }),
        json!({ "maximum": 1, "exclusiveMinimum": 0 }),
        json!({ "minimum": 9_007_199_254_740_993_u64 }),
        json!({ "uniqueItems": true }),
        json!({ "uniqueItems": true, "items": { "uniqueItems": true } }),
        json!({ "contains": { "const": 1 }, "maxItems": 15 }),
    ];
    let mut cases = Cases(0xc0de);
    let mut results = BTreeMap::new();
    for schema in &schemas {
        let validator = validator_of(&with_value(schema));
        for value in &values {
            for _ in 0..4 {
                let document = document_of(spelling(value, &mut cases));
                let result = agreed(&validator, &document, &format!("{value} under {schema}"));
                *results
                    .entry(result.contains("Ok(None)"))
                    .or_insert(0_usize) += 1;
            }
        }
    }
    assert!(results[&true] > 300 && results[&false] > 300, "{results:?}");
}

/// Bytes of any kind are the array of their bytes, read in place: against `items`,
/// `contains`, `uniqueItems`, the size keywords, `enum`, `const` and `byteArray` they get
/// the result the same bytes get as a list, and the first byte that fails is reported where
/// it stands.
#[test]
fn should_read_bytes_as_the_array_they_convert_to() {
    let every_byte: Vec<u8> = (0..=255).collect();
    let mut repeated = every_byte.clone();
    repeated.extend([9, 9, 200]);
    let byte_arrays: Vec<Vec<u8>> = vec![
        vec![],
        vec![0],
        vec![1, 2, 3],
        vec![3, 3],
        vec![10, 11, 12, 13, 250, 14, 250, 251],
        (0..20).collect(),
        (0..32).collect(),
        (100..136).collect(),
        every_byte,
        repeated,
        vec![7; 5_000],
    ];
    let schemas = [
        json!({ "type": "array", "byteArray": true, "minItems": 2, "maxItems": 40 }),
        json!({ "type": "array", "items": { "type": "u8", "maximum": 249 } }),
        json!({ "type": "array", "items": { "type": "integer", "minimum": 1 } }),
        json!({ "type": "array", "items": { "enum": [0, 1, 2, 3, 10, 11, 12, 13, 14] } }),
        json!({ "type": "array", "contains": { "const": 250 } }),
        json!({ "type": "array", "contains": { "minimum": 252 }, "uniqueItems": true }),
        json!({ "type": "array", "uniqueItems": true }),
        json!({ "enum": [[1, 2, 3], [3, 3], "a"] }),
        json!({ "const": [1, 2, 3] }),
        json!({ "type": "string" }),
        json!({ "type": ["array", "null"], "items": { "multipleOf": 2 }, "byteArray": true }),
        json!({ "$ref": "#/$defs/bytes" }),
    ];
    let mut cases = Cases(0xb17e5);
    let mut refusals = 0;
    for schema in &schemas {
        let mut root = with_value(schema);
        root["$defs"] = json!({
            "bytes": { "type": "array", "byteArray": true, "items": { "maximum": 200 } }
        });
        let validator = validator_of(&root);
        for bytes in &byte_arrays {
            let as_list = Value::Array(bytes.iter().map(|byte| Value::U8(*byte)).collect());
            let expected = agreed(&validator, &document_of(as_list), "as a list");
            for _ in 0..4 {
                let as_bytes = bytes_spelling(bytes.clone(), &mut cases);
                assert_eq!(
                    agreed(&validator, &document_of(as_bytes), "as bytes"),
                    expected,
                    "{bytes:?} under {schema}"
                );
            }
            refusals += usize::from(!expected.contains("Ok(None)"));
        }
    }
    assert!(refusals > 40, "{refusals}");

    // The first byte that fails is reported at its index, not at the first of its kind
    let validator = validator_of(&with_value(&json!({ "items": { "maximum": 249 } })));
    let result = agreed(
        &validator,
        &document_of(Value::Bytes(vec![10, 11, 12, 13, 250, 14, 250, 251])),
        "index",
    );
    assert!(result.contains("instance_path: \"/value/4\""), "{result}");

    // A list that only looks like bytes is held to `byteArray` element by element
    let validator = validator_of(&with_value(&json!({ "byteArray": true })));
    for (list, violation) in [
        (
            vec![Value::U8(1), Value::U16(256)],
            "256 is greater than the maximum of 255",
        ),
        (vec![Value::U8(1), Value::I8(-1)], "-1 is not of type"),
        (vec![Value::Float(1.0)], "1.0 is not of type"),
        (vec![Value::Bytes(vec![1])], "[1] is not of type"),
    ] {
        let result = agreed(&validator, &document_of(Value::Array(list)), "byteArray");
        assert!(result.contains(violation), "{result}");
    }
}

/// A byte array stands where an array stands for the depth the walk allows: nested one
/// level past the limit it is refused as the array it converts to is, where text there is
/// not.
#[test]
fn should_count_a_byte_array_as_the_array_it_converts_to_for_the_depth() {
    let schema = json!({
        "type": "object",
        "properties": { "a": { "type": "array", "items": { "type": "array", "items": {} } } },
    });
    let validator = validator_of(&schema);
    let document = |innermost: Value| {
        Value::Map(vec![(
            Value::Text("a".to_string()),
            Value::Array(vec![Value::Array(vec![innermost])]),
        )])
    };
    for (innermost, too_deep) in [
        (Value::Bytes(vec![1, 2]), true),
        (Value::Identifier([1; 32]), true),
        (Value::Array(vec![]), true),
        (Value::Map(vec![]), true),
        (Value::Text("a".to_string()), false),
        (Value::U8(1), false),
    ] {
        let value = document(innermost);
        for max_value_depth in [Some(2), Some(3), None] {
            let expected = through_json(&validator, &value, max_value_depth, None);
            assert_eq!(
                as_values(&validator, &value, max_value_depth, None),
                expected,
                "{value:?} at {max_value_depth:?}"
            );
            assert_eq!(
                expected.contains("document value depth 3 exceeds system maximum 2"),
                too_deep && max_value_depth == Some(2),
                "{expected}"
            );
        }
    }
}

/// An entry of a map is found by name in a map of any size: a document of many entries
/// under a schema that declares, requires and depends on as many gets the result its JSON
/// gets, and is checked in time that grows with its size, not with the square of it.
#[test]
fn should_find_the_entries_of_a_large_map_without_reading_it_for_each_name() {
    let entries = 20_000;
    let name = |index: usize| format!("property{index}");
    let properties: JsonMap<String, JsonValue> = (0..entries)
        .map(|index| (name(index), json!({ "type": "u8" })))
        .collect();
    let required: Vec<String> = (0..entries).map(name).collect();
    let dependent: JsonMap<String, JsonValue> = (0..entries)
        .map(|index| (name(index), json!([name((index + 1) % entries)])))
        .collect();
    let validator = validator_of(&json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "dependentRequired": dependent,
        "additionalProperties": false,
    }));
    // The entries in another order than the schema declares them
    let document = |count: usize| {
        Value::Map(
            (0..count)
                .rev()
                .map(|index| (Value::Text(name(index)), Value::U8(1)))
                .collect(),
        )
    };

    let whole = document(entries);
    let started = Instant::now();
    let result = validator
        .validate_value(&whole, Some(4), None)
        .expect("expected the check to run");
    let elapsed = started.elapsed();
    assert_eq!(result, None);
    // Reading the map once for each of the names would take 400 million comparisons three
    // times over; the bound is far above what the index takes and far below that
    assert!(elapsed.as_secs() < 5, "{elapsed:?}");

    assert!(agreed(&validator, &whole, "whole").contains("Ok(None)"));
    let missing = agreed(&validator, &document(entries - 1), "one missing");
    assert!(
        missing.contains("\\\"property19999\\\" is a required property"),
        "{missing}"
    );
    let mut with_another = document(entries);
    if let Value::Map(map) = &mut with_another {
        map.insert(7, (Value::Text("another".to_string()), Value::U8(1)));
    }
    let unexpected = agreed(&validator, &with_another, "one more");
    assert!(
        unexpected.contains("[\\\"another\\\"] were unexpected"),
        "{unexpected}"
    );

    // A long list of large objects, equal but for the order of their entries, is found to
    // repeat without reading one object for each entry of the other
    let validator = validator_of(&with_value(&json!({ "uniqueItems": true })));
    let object = |reversed: bool| {
        let mut entries: Vec<(Value, Value)> = (0..entries)
            .map(|index| (Value::Text(name(index)), Value::U8(1)))
            .collect();
        if reversed {
            entries.reverse();
        }
        Value::Map(entries)
    };
    let mut list: Vec<Value> = (0..20).map(Value::U8).collect();
    list.push(object(false));
    list.push(object(true));
    let started = Instant::now();
    let result = validator
        .validate_value(&document_of(Value::Array(list.clone())), Some(4), None)
        .expect("expected the check to run");
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    assert!(format!("{result:?}").contains("uniqueItems"), "{result:?}");
    assert!(agreed(&validator, &document_of(Value::Array(list)), "repeat").contains("unique"));
}

/// A large map is indexed by name once for the whole check, however many schemas read it:
/// a schema and the one its `$ref` names, and the `items` and the `contains` of the list
/// holding it.
#[test]
fn should_index_a_large_map_once_however_many_schemas_read_it() {
    let names: Vec<String> = (0..40).map(|index| format!("property{index}")).collect();
    let object = || {
        Value::Map(
            names
                .iter()
                .map(|name| (Value::Text(name.clone()), Value::U8(1)))
                .collect(),
        )
    };
    let validator = validator_of(&json!({
        "type": "object",
        "properties": {
            "value": {
                "type": "array",
                "items": { "$ref": "#/$defs/whole", "required": [names[0]] },
                "contains": { "required": [names[39]], "minProperties": 40 },
            }
        },
        "$defs": { "whole": { "required": names, "maxProperties": 40 } },
    }));
    let document = document_of(Value::Array(vec![object(), object(), object()]));

    let indexed_before = MAPS_INDEXED.get();
    let result = validator
        .validate_value(&document, Some(8), None)
        .expect("expected the check to run");
    assert_eq!(result, None);
    // Three maps, each read by three schemas of `items` and by `contains` for the first
    assert_eq!(MAPS_INDEXED.get() - indexed_before, 3);
    assert!(agreed(&validator, &document, "indexed once").contains("Ok(None)"));
}
