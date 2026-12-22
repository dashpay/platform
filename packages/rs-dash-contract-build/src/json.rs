//! Arguments and results as JSON, by the types a package declares.
//!
//! Bytes are base64 and identifiers base58, as everywhere in Platform's JSON. An integer is a
//! number, or a string of digits, which every integer over 2^53 is returned as.

use crate::error::{BuildError, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use dash_sdk_contract::declare::{EntrySpec, Type};
use dash_sdk_contract::value::{Properties, Value};
use dashvm::abi::codec::{decode, encode};
use dpp::prelude::Identifier;
use dpp::smart_contract::value::to_json as to_untyped_json;
use serde_json::{Map, Number, Value as Json};

/// Encodes the arguments of a method: a list in their order, or an object with their names.
pub fn encode_arguments(entry: &EntrySpec, arguments: Json) -> Result<Vec<u8>> {
    let mut arguments = match arguments {
        Json::Array(values) => {
            if values.len() != entry.arguments.len() {
                return Err(wrong(
                    &entry.name,
                    format!("{} arguments", entry.arguments.len()),
                    format!("{} of them", values.len()),
                ));
            }
            let names = entry.arguments.iter().map(|argument| argument.name.clone());
            names.zip(values).collect::<Map<_, _>>()
        }
        Json::Object(arguments) => arguments,
        other => return Err(wrong(&entry.name, "a list or an object", other)),
    };
    let values = entry
        .arguments
        .iter()
        .map(|argument| {
            let value = arguments.remove(&argument.name).unwrap_or(Json::Null);
            from_json(value, &argument.ty, &argument.name)
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(name) = arguments.keys().next() {
        return Err(wrong(&entry.name, "no more arguments", name));
    }
    encode(&values).map_err(|error| BuildError::Value(error.to_string()))
}

/// Decodes what a method returned.
pub fn decode_result(entry: &EntrySpec, bytes: &[u8]) -> Result<Json> {
    let value = decode(bytes).map_err(|error| BuildError::Value(error.to_string()))?;
    to_json(value, &entry.returns)
}

/// A missing value is `null`, which only some types take.
fn from_json(value: Json, ty: &Type, place: &str) -> Result<Value> {
    Ok(match (ty, value) {
        (Type::Nothing | Type::Any | Type::Optional(_), Json::Null) => Value::Null,
        (Type::Optional(ty), value) => from_json(value, ty, place)?,
        (Type::Any, Json::Bool(value)) | (Type::Bool, Json::Bool(value)) => Value::Bool(value),
        (Type::Any, Json::Number(value)) => any_number(&value, place)?,
        (Type::Any, Json::String(value)) | (Type::Text, Json::String(value)) => Value::Text(value),
        (Type::Any, Json::Array(values)) => Value::Array(
            values
                .into_iter()
                .map(|value| from_json(value, &Type::Any, place))
                .collect::<Result<_>>()?,
        ),
        (Type::Any, Json::Object(fields)) => Value::Map(
            fields
                .into_iter()
                .map(|(name, value)| Ok((name, from_json(value, &Type::Any, place)?)))
                .collect::<Result<Properties>>()?,
        ),
        (Type::Integer { signed, bits }, Json::Number(value)) => {
            integer(&value.to_string(), *signed, *bits, place)?
        }
        (Type::Integer { signed, bits }, Json::String(value)) => {
            integer(&value, *signed, *bits, place)?
        }
        (Type::Float, Json::Number(value)) => Value::F64(
            value
                .as_f64()
                .ok_or_else(|| wrong(place, "a float", &value))?,
        ),
        (Type::Bytes { length }, Json::String(value)) => {
            let bytes = BASE64_STANDARD
                .decode(&value)
                .map_err(|_| wrong(place, "bytes in base64", &value))?;
            match length {
                Some(length) if bytes.len() != *length as usize => {
                    return Err(wrong(
                        place,
                        format!("{length} bytes"),
                        format!("{} bytes", bytes.len()),
                    ))
                }
                _ => Value::Bytes(bytes),
            }
        }
        (Type::Identifier, Json::String(value)) => Value::Identifier(
            Identifier::from_base58_text(&value)
                .map(|id| id.to_buffer())
                .ok_or_else(|| wrong(place, "an identifier in base58", &value))?,
        ),
        (Type::List(ty), Json::Array(values)) => Value::Array(
            values
                .into_iter()
                .map(|value| from_json(value, ty, place))
                .collect::<Result<_>>()?,
        ),
        (Type::Object { name, fields }, Json::Object(mut values)) => {
            let mut properties = Properties::default();
            for field in fields {
                let value = values.remove(&field.name).unwrap_or(Json::Null);
                let place = format!("{place}.{}", field.name);
                match from_json(value, &field.ty, &place)? {
                    Value::Null => {}
                    value => {
                        properties.insert(field.name.clone(), value);
                    }
                }
            }
            if let Some(unknown) = values.keys().next() {
                return Err(wrong(place, format!("a {name}"), unknown));
            }
            Value::Map(properties)
        }
        (Type::Choice { variants, .. }, Json::String(value)) if variants.contains(&value) => {
            Value::Text(value)
        }
        (ty, value) => return Err(wrong(place, name(ty), value)),
    })
}

fn to_json(value: Value, ty: &Type) -> Result<Json> {
    Ok(match (ty, value) {
        (Type::Optional(_), Value::Null) => Json::Null,
        (Type::Optional(ty), value) => to_json(value, ty)?,
        (Type::List(ty), Value::Array(values)) => values
            .into_iter()
            .map(|value| to_json(value, ty))
            .collect::<Result<_>>()?,
        (Type::Object { fields, .. }, Value::Map(mut properties)) => fields
            .iter()
            .map(|field| {
                let value = properties.remove(&field.name).unwrap_or(Value::Null);
                Ok((field.name.clone(), to_json(value, &field.ty)?))
            })
            .collect::<Result<_>>()?,
        // The other types say no more than their values do.
        (_, value) => to_untyped_json(value),
    })
}

fn integer(digits: &str, signed: bool, bits: u8, place: &str) -> Result<Value> {
    let value = match (signed, bits) {
        (false, 128) => digits.parse().ok().map(Value::U128),
        (true, 128) => digits.parse().ok().map(Value::I128),
        (false, bits) => digits
            .parse::<u64>()
            .ok()
            .filter(|value| value.checked_shr(bits.into()).unwrap_or(0) == 0)
            .map(Value::U64),
        (true, bits) => digits
            .parse::<i64>()
            .ok()
            .filter(|value| {
                let sign_and_above = value.checked_shr(u32::from(bits).saturating_sub(1));
                matches!(sign_and_above, Some(0 | -1))
            })
            .map(Value::I64),
    };
    let ty = Type::Integer { signed, bits };
    value.ok_or_else(|| wrong(place, name(&ty), digits))
}

fn any_number(value: &Number, place: &str) -> Result<Value> {
    if let Some(value) = value.as_u64() {
        return Ok(Value::U64(value));
    }
    if let Some(value) = value.as_i64() {
        return Ok(Value::I64(value));
    }
    value
        .as_f64()
        .map(Value::F64)
        .ok_or_else(|| wrong(place, "a number", value))
}

fn name(ty: &Type) -> String {
    match ty {
        Type::Nothing => "nothing".to_string(),
        Type::Any => "a value".to_string(),
        Type::Bool => "a boolean".to_string(),
        Type::Integer { signed, bits } => {
            format!(
                "an integer of type {}{bits}",
                if *signed { 'i' } else { 'u' }
            )
        }
        Type::Float => "a float".to_string(),
        Type::Text => "a string".to_string(),
        Type::Bytes { .. } => "bytes in base64".to_string(),
        Type::Identifier => "an identifier in base58".to_string(),
        Type::List(_) => "a list".to_string(),
        Type::Optional(ty) => name(ty),
        Type::Object { name, .. } => format!("an object of type {name}"),
        Type::Choice { variants, .. } => format!("one of {}", variants.join(", ")),
    }
}

fn wrong(place: &str, expected: impl ToString, got: impl ToString) -> BuildError {
    BuildError::Value(format!(
        "{place}: expected {}, got {}",
        expected.to_string(),
        got.to_string()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk_contract::declare::{ArgumentSpec, ObjectField};
    use serde_json::json;

    fn entry(arguments: Vec<(&str, Type)>, returns: Type) -> EntrySpec {
        EntrySpec {
            name: "test".to_string(),
            method: None,
            arguments: arguments
                .into_iter()
                .map(|(name, ty)| ArgumentSpec {
                    name: name.to_string(),
                    ty,
                })
                .collect(),
            returns,
            read_only: true,
        }
    }

    fn integer_of(signed: bool, bits: u8) -> Type {
        Type::Integer { signed, bits }
    }

    #[test]
    fn should_return_what_it_was_given() {
        let object = Type::Object {
            name: "Everything".to_string(),
            fields: [
                ("small", integer_of(false, 8)),
                ("large", integer_of(true, 128)),
                ("exact", integer_of(false, 64)),
                ("half", Type::Float),
                ("bytes", Type::Bytes { length: Some(3) }),
                ("id", Type::Identifier),
                ("maybe", Type::Optional(Box::new(Type::Bool))),
                (
                    "side",
                    Type::Choice {
                        name: "Side".to_string(),
                        variants: vec!["Left".to_string(), "Right".to_string()],
                    },
                ),
            ]
            .into_iter()
            .map(|(name, ty)| ObjectField {
                name: name.to_string(),
                ty,
                options: vec![],
            })
            .collect(),
        };
        let list = Type::List(Box::new(object));
        let entry = entry(vec![("list", list.clone())], list);
        let given = json!([{
            "small": 255,
            "large": "-170141183460469231731687303715884105728",
            "exact": "9007199254740993",
            "half": 0.5,
            "bytes": "AQID",
            "id": "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF",
            "maybe": null,
            "side": "Left",
        }]);

        for arguments in [json!([given]), json!({ "list": given })] {
            let encoded = encode_arguments(&entry, arguments).expect("expected arguments");
            let [value]: [Value; 1] = decode::<Vec<Value>>(&encoded)
                .expect("expected a list")
                .try_into()
                .expect("expected one argument");
            let returned = encode(&value).expect("expected a result");
            assert_eq!(
                decode_result(&entry, &returned).expect("expected JSON"),
                given
            );
        }
    }

    #[test]
    fn should_refuse_what_the_method_does_not_take() {
        for (ty, value) in [
            (integer_of(false, 8), json!(256)),
            (integer_of(false, 64), json!(-1)),
            (integer_of(true, 8), json!(128)),
            (integer_of(true, 8), json!(-129)),
            (integer_of(true, 64), json!(1.5)),
            (Type::Text, json!(null)),
            (Type::Bytes { length: Some(2) }, json!("AQID")),
            (Type::Identifier, json!("not an id")),
        ] {
            let entry = entry(vec![("value", ty)], Type::Nothing);
            assert!(
                encode_arguments(&entry, json!([value])).is_err(),
                "{value} was accepted"
            );
        }
        let entry = entry(vec![("value", Type::Bool)], Type::Nothing);
        assert!(encode_arguments(&entry, json!([])).is_err());
        assert!(encode_arguments(&entry, json!({ "value": true, "other": 1 })).is_err());
    }
}
