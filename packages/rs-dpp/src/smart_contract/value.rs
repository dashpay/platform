//! The arguments and results of a contract's methods as Platform values.
//!
//! A contract tells an identifier from a string and a float from an integer, which not every
//! client can. A client that cannot writes such an argument as an object with one of these
//! names alone, which [`encode_arguments`] replaces with the value it stands for:
//!
//! | object | value |
//! |---|---|
//! | `{ "$identifier": "<base58>" }` | an identifier |
//! | `{ "$bytes": "<base64>" }` | bytes |
//! | `{ "$integer": "<digits>" }` | an integer of up to 128 bits |
//! | `{ "$float": <number> }` | a float |

#[cfg(feature = "json-conversion")]
use crate::serialization::json::safe_integer::JS_MAX_SAFE_INTEGER;
use dashvm_abi::codec::{decode, encode, CodecError};
use dashvm_abi::value::{Value as ContractValue, MAX_VALUE_DEPTH, MAX_VALUE_ELEMENTS};
#[cfg(feature = "json-conversion")]
use platform_value::string_encoding::encode as encode_text;
use platform_value::string_encoding::{decode as decode_text, Encoding};
use platform_value::{BinaryData, Value};
#[cfg(feature = "json-conversion")]
use serde_json::{Number, Value as JsonValue};
use thiserror::Error;

/// Why a value cannot be given to a contract, or read from one.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ContractValueError {
    /// It nests too deeply, is too long, or has a key or a type that contracts do not know.
    #[error("a contract cannot hold this value")]
    Unfit,
    /// The object that stands for a value does not hold one.
    #[error("{0} does not hold a value of its name")]
    InvalidTag(&'static str),
    /// The value is encoded wrongly.
    #[error("the value is encoded wrongly: {0}")]
    Codec(CodecError),
}

/// Encodes the arguments of a method, in the order it takes them.
pub fn encode_arguments(arguments: Vec<Value>) -> Result<BinaryData, ContractValueError> {
    let arguments = arguments
        .into_iter()
        .map(|argument| to_contract_value(&untagged(argument, 0)?))
        .collect::<Result<Vec<_>, _>>()?;
    let bytes = encode(&arguments).map_err(ContractValueError::Codec)?;
    Ok(BinaryData::new(bytes))
}

/// Decodes what a method returned.
pub fn decode_returned(bytes: &[u8]) -> Result<ContractValue, ContractValueError> {
    decode(bytes).map_err(ContractValueError::Codec)
}

/// A contract's value, as Platform holds it.
pub fn from_contract_value(value: ContractValue) -> Value {
    match value {
        ContractValue::Null => Value::Null,
        ContractValue::Bool(value) => Value::Bool(value),
        ContractValue::U64(value) => Value::U64(value),
        ContractValue::I64(value) => Value::I64(value),
        ContractValue::U128(value) => Value::U128(value),
        ContractValue::I128(value) => Value::I128(value),
        ContractValue::F64(value) => Value::Float(value),
        ContractValue::Text(value) => Value::Text(value),
        ContractValue::Bytes(value) => Value::Bytes(value),
        ContractValue::Identifier(value) => Value::Identifier(value),
        ContractValue::Array(values) => {
            Value::Array(values.into_iter().map(from_contract_value).collect())
        }
        ContractValue::Map(properties) => Value::Map(
            properties
                .0
                .into_iter()
                .map(|(key, value)| (Value::Text(key), from_contract_value(value)))
                .collect(),
        ),
    }
}

/// A value of Platform, as a contract holds it.
pub fn to_contract_value(value: &Value) -> Result<ContractValue, ContractValueError> {
    to_contract_value_at(value, 0)
}

fn to_contract_value_at(value: &Value, depth: usize) -> Result<ContractValue, ContractValueError> {
    // A contract could not decode more than this.
    if depth > MAX_VALUE_DEPTH {
        return Err(ContractValueError::Unfit);
    }
    let bytes = |bytes: &[u8]| Ok(ContractValue::Bytes(bytes.to_vec()));
    match value {
        Value::Null => Ok(ContractValue::Null),
        Value::Bool(value) => Ok(ContractValue::Bool(*value)),
        Value::U8(value) => Ok(ContractValue::U64((*value).into())),
        Value::U16(value) => Ok(ContractValue::U64((*value).into())),
        Value::U32(value) => Ok(ContractValue::U64((*value).into())),
        Value::U64(value) => Ok(ContractValue::U64(*value)),
        Value::I8(value) => Ok(ContractValue::I64((*value).into())),
        Value::I16(value) => Ok(ContractValue::I64((*value).into())),
        Value::I32(value) => Ok(ContractValue::I64((*value).into())),
        Value::I64(value) => Ok(ContractValue::I64(*value)),
        Value::U128(value) => Ok(ContractValue::U128(*value)),
        Value::I128(value) => Ok(ContractValue::I128(*value)),
        Value::Float(value) => Ok(ContractValue::F64(*value)),
        Value::Text(value) => Ok(ContractValue::Text(value.clone())),
        Value::Bytes(value) => bytes(value),
        Value::Bytes20(value) => bytes(value),
        Value::Bytes32(value) => bytes(value),
        Value::Bytes36(value) => bytes(value),
        Value::Identifier(value) => Ok(ContractValue::Identifier(*value)),
        Value::Array(values) if values.len() <= MAX_VALUE_ELEMENTS => values
            .iter()
            .map(|value| to_contract_value_at(value, depth + 1))
            .collect::<Result<_, _>>()
            .map(ContractValue::Array),
        Value::Map(entries) if entries.len() <= MAX_VALUE_ELEMENTS => entries
            .iter()
            .map(|(key, value)| match key {
                Value::Text(key) => Ok((key.clone(), to_contract_value_at(value, depth + 1)?)),
                _ => Err(ContractValueError::Unfit),
            })
            .collect::<Result<_, _>>()
            .map(ContractValue::Map),
        _ => Err(ContractValueError::Unfit),
    }
}

/// A contract's value as JSON: bytes as base64, an identifier as base58, and as a string an
/// integer that not every reader of JSON keeps exact and a float that JSON has no number for.
#[cfg(feature = "json-conversion")]
pub fn to_json(value: ContractValue) -> JsonValue {
    let number = |digits: String, magnitude: u128| match digits.parse::<Number>() {
        Ok(number) if magnitude <= u128::from(JS_MAX_SAFE_INTEGER) => JsonValue::Number(number),
        _ => JsonValue::String(digits),
    };
    match value {
        ContractValue::Null => JsonValue::Null,
        ContractValue::Bool(value) => value.into(),
        ContractValue::U64(value) => number(value.to_string(), value.into()),
        ContractValue::I64(value) => number(value.to_string(), value.unsigned_abs().into()),
        ContractValue::U128(value) => number(value.to_string(), value),
        ContractValue::I128(value) => number(value.to_string(), value.unsigned_abs()),
        ContractValue::F64(value) => {
            Number::from_f64(value).map_or_else(|| value.to_string().into(), JsonValue::Number)
        }
        ContractValue::Text(value) => value.into(),
        ContractValue::Bytes(value) => encode_text(&value, Encoding::Base64).into(),
        ContractValue::Identifier(value) => encode_text(&value, Encoding::Base58).into(),
        ContractValue::Array(values) => values.into_iter().map(to_json).collect(),
        ContractValue::Map(properties) => properties
            .0
            .into_iter()
            .map(|(key, value)| (key, to_json(value)))
            .collect(),
    }
}

/// Replaces every object that stands for a value.
fn untagged(value: Value, depth: usize) -> Result<Value, ContractValueError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(ContractValueError::Unfit);
    }
    Ok(match value {
        Value::Array(values) => Value::Array(
            values
                .into_iter()
                .map(|value| untagged(value, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        Value::Map(entries) => match entries.as_slice() {
            [(Value::Text(tag), value)] if tag.starts_with('$') => match tag.as_str() {
                "$identifier" => tagged_identifier(value),
                "$bytes" => tagged_bytes(value),
                "$integer" => tagged_integer(value),
                "$float" => tagged_float(value),
                _ => Err(ContractValueError::Unfit),
            }?,
            _ => Value::Map(
                entries
                    .into_iter()
                    .map(|(key, value)| Ok((key, untagged(value, depth + 1)?)))
                    .collect::<Result<_, _>>()?,
            ),
        },
        value => value,
    })
}

fn tagged_identifier(value: &Value) -> Result<Value, ContractValueError> {
    let id = match value {
        Value::Text(text) => decode_text(text, Encoding::Base58).ok(),
        Value::Identifier(id) => Some(id.to_vec()),
        value => value.as_bytes().cloned(),
    };
    id.and_then(|id| id.try_into().ok())
        .map(Value::Identifier)
        .ok_or(ContractValueError::InvalidTag("$identifier"))
}

fn tagged_bytes(value: &Value) -> Result<Value, ContractValueError> {
    let bytes = match value {
        Value::Text(text) => decode_text(text, Encoding::Base64).ok(),
        value => value.as_bytes().cloned(),
    };
    bytes
        .map(Value::Bytes)
        .ok_or(ContractValueError::InvalidTag("$bytes"))
}

fn tagged_integer(value: &Value) -> Result<Value, ContractValueError> {
    match value {
        Value::Text(digits) => digits
            .parse()
            .map(Value::U128)
            .or_else(|_| digits.parse().map(Value::I128))
            .ok(),
        value if value.is_integer() => Some(value.clone()),
        _ => None,
    }
    .ok_or(ContractValueError::InvalidTag("$integer"))
}

fn tagged_float(value: &Value) -> Result<Value, ContractValueError> {
    value
        .to_float()
        .map(Value::Float)
        .map_err(|_| ContractValueError::InvalidTag("$float"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_value::{platform_value, Identifier};

    #[test]
    fn should_keep_every_value_a_contract_returns() {
        let value = platform_value!({
            "id": Identifier::new([7; 32]),
            "list": [1u64, -2i64, null, true],
            "bytes": Value::Bytes(vec![1, 2]),
            "wide": Value::U128(u128::MAX),
            "text": "a",
            "half": 0.5,
        });
        let encoded = encode(&to_contract_value(&value).expect("expected a value"))
            .expect("expected to encode");
        let returned = decode_returned(&encoded).expect("expected a value");
        assert_eq!(
            from_contract_value(returned),
            platform_value!({
                "bytes": Value::Bytes(vec![1, 2]),
                "half": 0.5,
                "id": Identifier::new([7; 32]),
                "list": [1u64, -2i64, null, true],
                "text": "a",
                "wide": Value::U128(u128::MAX),
            })
        );
    }

    #[cfg(feature = "json-conversion")]
    #[test]
    fn should_write_json_every_reader_understands() {
        let value = [
            ("id", ContractValue::Identifier([2; 32])),
            ("bytes", ContractValue::Bytes(vec![1, 2])),
            ("exact", ContractValue::U64(JS_MAX_SAFE_INTEGER)),
            ("wide", ContractValue::I128(i128::MIN)),
            ("none", ContractValue::F64(f64::NAN)),
        ];
        let value = value
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect();
        assert_eq!(
            to_json(ContractValue::Map(value)),
            serde_json::json!({
                "id": "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR",
                "bytes": "AQI=",
                "exact": JS_MAX_SAFE_INTEGER,
                "wide": "-170141183460469231731687303715884105728",
                "none": "NaN",
            })
        );
    }

    #[test]
    fn should_replace_what_stands_for_a_value_at_any_depth() {
        let id = "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR"; // 32 bytes of 2
        let arguments = vec![platform_value!({
            "to": { "$identifier": id },
            "amounts": [{ "$integer": "-170141183460469231731687303715884105728" }],
            "share": { "$float": 1u64 },
            "proof": { "$bytes": "AQI=" },
        })];
        let encoded = encode_arguments(arguments).expect("expected to encode");
        let decoded: Vec<ContractValue> = decode(encoded.as_slice()).expect("expected arguments");
        assert_eq!(
            decoded
                .into_iter()
                .map(from_contract_value)
                .collect::<Vec<_>>(),
            vec![platform_value!({
                "amounts": [Value::I128(i128::MIN)],
                "proof": Value::Bytes(vec![1, 2]),
                "share": 1.0,
                "to": Identifier::new([2; 32]),
            })]
        );
    }

    #[test]
    fn should_refuse_what_stands_for_no_value() {
        for argument in [
            platform_value!({ "$identifier": "short" }),
            platform_value!({ "$integer": "1.5" }),
            platform_value!({ "$float": "1" }),
            platform_value!({ "$bytes": 5u64 }),
            platform_value!({ "$date": 5u64 }),
        ] {
            encode_arguments(vec![argument]).expect_err("expected an error");
        }
    }
}
