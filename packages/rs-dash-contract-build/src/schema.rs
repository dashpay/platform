//! Turns the declaration of a stored struct into a document schema of Platform.
//!
//! Only the spelling is decided here. Whether the schema makes a document type is up to
//! Platform's validation.

use crate::error::{BuildError, Result};
use dash_sdk_contract::declare::{CollectionSpec, IndexSpec, ObjectField, SchemaOption, Type};
use serde_json::{json, Map, Value};

/// The schema of a document type.
pub fn document_schema(collection: &CollectionSpec) -> Result<Value> {
    let place = |what: &str| format!("{}.{what}", collection.name);
    let mut properties = Map::new();
    let mut required = vec![];
    for field in &collection.fields {
        let place = place(&field.name);
        let (ty, optional) = unwrapped(&field.ty);
        let mut schema = property_schema(ty, &place)?;
        set(&mut schema, "position", json!(field.position), &place)?;
        apply(&mut schema, &field.options, &place)?;
        if !optional {
            required.push(field.name.clone());
        }
        if properties
            .insert(field.name.clone(), Value::Object(schema))
            .is_some()
        {
            return Err(twice(&place));
        }
    }
    for field in &collection.system_fields {
        if !required.contains(field) {
            required.push(field.clone());
        }
    }

    let mut schema = Map::new();
    schema.insert("type".to_string(), json!("object"));
    schema.insert("properties".to_string(), Value::Object(properties));
    schema.insert("additionalProperties".to_string(), json!(false));
    if !required.is_empty() {
        schema.insert("required".to_string(), json!(required));
    }
    if !collection.indexes.is_empty() {
        let indexes = collection
            .indexes
            .iter()
            .map(|index| index_schema(index, &place(&index.name)))
            .collect::<Result<Vec<_>>>()?;
        schema.insert("indices".to_string(), Value::Array(indexes));
    }
    apply(&mut schema, &collection.options, &collection.name)?;
    Ok(Value::Object(schema))
}

fn index_schema(index: &IndexSpec, place: &str) -> Result<Value> {
    let mut schema = Map::new();
    schema.insert("name".to_string(), json!(index.name));
    let properties: Vec<Value> = index
        .fields
        .iter()
        .map(|field| json!({ field.as_str(): "asc" }))
        .collect();
    schema.insert("properties".to_string(), Value::Array(properties));
    apply(&mut schema, &index.options, place)?;
    Ok(Value::Object(schema))
}

/// The type a property holds, and whether it may be missing.
fn unwrapped(ty: &Type) -> (&Type, bool) {
    match ty {
        Type::Optional(ty) => (ty, true),
        ty => (ty, false),
    }
}

fn property_schema(ty: &Type, place: &str) -> Result<Map<String, Value>> {
    let schema = match ty {
        Type::Bool => json!({ "type": "boolean" }),
        Type::Integer { signed, bits } if *bits <= 64 => {
            let sign = if *signed { 'i' } else { 'u' };
            json!({ "type": format!("{sign}{bits}") })
        }
        Type::Float => json!({ "type": "number" }),
        Type::Text => json!({ "type": "string" }),
        Type::Bytes { length: None } => json!({ "type": "array", "byteArray": true }),
        Type::Bytes {
            length: Some(length),
        } => json!({
            "type": "array",
            "byteArray": true,
            "minItems": length,
            "maxItems": length,
        }),
        Type::Identifier => json!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
        }),
        Type::List(item) => {
            let (item, false) = unwrapped(item) else {
                return Err(not_stored(place, "a list of values that may be missing"));
            };
            json!({ "type": "array", "items": property_schema(item, place)? })
        }
        Type::Choice { variants, .. } => json!({ "type": "string", "enum": variants }),
        Type::Object { fields, .. } => object_schema(fields, place)?,
        Type::Optional(_) => return Err(not_stored(place, "an option inside of an option")),
        Type::Integer { .. } => return Err(not_stored(place, "an integer of 128 bits")),
        Type::Nothing => return Err(not_stored(place, "a value that is always missing")),
        Type::Any => return Err(not_stored(place, "a value of any type")),
    };
    match schema {
        Value::Object(schema) => Ok(schema),
        _ => Err(not_stored(place, "this type")),
    }
}

fn object_schema(fields: &[ObjectField], place: &str) -> Result<Value> {
    let mut properties = Map::new();
    let mut required = vec![];
    for field in fields {
        let place = format!("{place}.{}", field.name);
        let (ty, optional) = unwrapped(&field.ty);
        let mut schema = property_schema(ty, &place)?;
        apply(&mut schema, &field.options, &place)?;
        if !schema.contains_key("position") {
            return Err(BuildError::Declaration(format!(
                "{place} is stored, so it needs `#[field(position = ..)]`"
            )));
        }
        if !optional {
            required.push(field.name.clone());
        }
        properties.insert(field.name.clone(), Value::Object(schema));
    }
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    Ok(schema)
}

fn apply(schema: &mut Map<String, Value>, options: &[SchemaOption], place: &str) -> Result<()> {
    options.iter().try_for_each(|SchemaOption { name, json }| {
        let value = serde_json::from_str(json).map_err(|error| {
            BuildError::Declaration(format!("{place}: `{name}` is not JSON: {error}: {json}"))
        })?;
        set(schema, name, value, place)
    })
}

/// Sets a key. Saying the same twice is fine, saying two things is not.
fn set(schema: &mut Map<String, Value>, name: &str, value: Value, place: &str) -> Result<()> {
    match schema.get(name) {
        Some(before) if *before != value => Err(BuildError::Declaration(format!(
            "{place}: `{name}` is {before}, and is declared as {value} too"
        ))),
        _ => {
            schema.insert(name.to_string(), value);
            Ok(())
        }
    }
}

fn twice(place: &str) -> BuildError {
    BuildError::Declaration(format!("{place} is declared twice"))
}

fn not_stored(place: &str, what: &str) -> BuildError {
    BuildError::Declaration(format!("{place}: a document cannot hold {what}"))
}
