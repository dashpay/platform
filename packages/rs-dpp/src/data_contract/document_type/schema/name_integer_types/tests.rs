use crate::data_contract::config::v1::DataContractConfigSettersV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::{DocumentPropertyType, DocumentType};
use crate::ProtocolError;
use platform_value::{platform_value, Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// A document type with a `label` and the property `n` declared as `property`.
fn schema_with(property: Value) -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "maxLength": 20, "position": 0 },
            "n": property,
        },
        "additionalProperties": false,
    })
}

fn named(schema: &Value, sized_integer_types: bool) -> Option<Value> {
    DocumentType::schema_naming_integer_types(
        schema,
        None,
        sized_integer_types,
        PlatformVersion::latest(),
    )
    .expect("expected the integer types to be named")
}

/// The `type` the property `n` of `schema` declares.
fn type_of_n(schema: &Value) -> String {
    schema
        .get_value_at_path("properties.n.type")
        .expect("expected the property to declare a type")
        .to_text()
        .expect("expected a type that is text")
}

/// The document type `schema` builds at `platform_version`, without the rules of
/// registration, in a contract whose config sets `sizedIntegerTypes` to `sized`.
fn built(
    schema: &Value,
    sized: bool,
    platform_version: &PlatformVersion,
) -> Result<DocumentType, ProtocolError> {
    let mut config =
        DataContractConfig::default_for_version(platform_version).expect("expected a config");
    config.set_sized_integer_types_enabled(sized);
    DocumentType::try_from_schema(
        Identifier::new([1; 32]),
        1,
        config.version(),
        "note",
        schema.clone(),
        None,
        &BTreeMap::new(),
        &config,
        false,
        &mut vec![],
        platform_version,
    )
}

/// Each way the bounds of an integer property gave it a type through protocol version 15:
/// the keywords, and the type in a contract that sizes its integers.
fn bounded_integers() -> Vec<(Value, &'static str)> {
    vec![
        // Nothing bounds it
        (platform_value!({}), "i64"),
        // Both bounds: the narrowest type that holds them, unsigned from a minimum of zero
        (platform_value!({ "minimum": 0, "maximum": 255 }), "u8"),
        (platform_value!({ "minimum": 0, "maximum": 256 }), "u16"),
        (platform_value!({ "minimum": 1, "maximum": 65535 }), "u16"),
        (platform_value!({ "minimum": 0, "maximum": 65536 }), "u32"),
        (
            platform_value!({ "minimum": 0, "maximum": 4294967295u64 }),
            "u32",
        ),
        (
            platform_value!({ "minimum": 0, "maximum": 4294967296u64 }),
            "u64",
        ),
        (platform_value!({ "minimum": -128, "maximum": 127 }), "i8"),
        (platform_value!({ "minimum": -129, "maximum": 127 }), "i16"),
        (platform_value!({ "minimum": -1, "maximum": 128 }), "i16"),
        (
            platform_value!({ "minimum": -32768, "maximum": 32767 }),
            "i16",
        ),
        (platform_value!({ "minimum": -32769, "maximum": 0 }), "i32"),
        (
            platform_value!({ "minimum": -2147483648i64, "maximum": 2147483647 }),
            "i32",
        ),
        (
            platform_value!({ "minimum": -2147483649i64, "maximum": 0 }),
            "i64",
        ),
        // A minimum alone: 64 bits, unsigned from zero
        (platform_value!({ "minimum": 0 }), "u64"),
        (platform_value!({ "minimum": 5 }), "u64"),
        (platform_value!({ "minimum": -1 }), "i64"),
        // A maximum alone: the narrowest unsigned type that holds it
        (platform_value!({ "maximum": 255 }), "u8"),
        (platform_value!({ "maximum": 256 }), "u16"),
        (platform_value!({ "maximum": 70000 }), "u32"),
        (platform_value!({ "maximum": 5000000000u64 }), "u64"),
        // No bound: the integers of its `enum`
        (platform_value!({ "enum": [0, 1, 2] }), "u8"),
        (platform_value!({ "enum": [-1, 1] }), "i8"),
        (platform_value!({ "enum": [0, 300] }), "u16"),
        (platform_value!({ "enum": [7] }), "u8"),
        (platform_value!({ "enum": [70000] }), "u32"),
        // A bound comes before the `enum`
        (platform_value!({ "minimum": 0, "enum": [1, 2] }), "u64"),
    ]
}

fn integer_with(keywords: &Value) -> Value {
    let mut property = platform_value!({ "type": "integer", "position": 1 });
    for (key, value) in keywords.as_map().expect("expected keywords") {
        property
            .insert(key.to_text().expect("expected a keyword"), value.clone())
            .expect("expected to set a keyword");
    }
    property
}

#[test]
fn should_name_the_type_the_bounds_of_an_integer_gave_it() {
    for (keywords, expected) in bounded_integers() {
        let schema = schema_with(integer_with(&keywords));
        let named = named(&schema, true).expect("expected a type to be named");
        assert_eq!(type_of_n(&named), expected, "{keywords}");
        // Nothing but the type changes
        let mut restored = named.clone();
        restored
            .set_value_at_path("properties.n", "type", Value::Text("integer".to_string()))
            .expect("expected to set the type back");
        assert_eq!(restored, schema, "{keywords}");
        // And naming again changes nothing
        assert_eq!(super::tests::named(&named, true), None, "{keywords}");
    }
}

#[test]
fn should_name_every_integer_i64_in_a_contract_that_does_not_size_them() {
    for (keywords, _) in bounded_integers() {
        let schema = schema_with(integer_with(&keywords));
        let named = named(&schema, false).expect("expected a type to be named");
        assert_eq!(type_of_n(&named), "i64", "{keywords}");
    }
}

/// The schema naming its integer types builds, at protocol version 16, the property the
/// schema that left them to its bounds builds at protocol version 15: the proof that the
/// rewrite of a contract changes no type.
#[test]
fn should_build_the_property_the_schema_built_before() {
    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    let latest = PlatformVersion::latest();
    for sized in [true, false] {
        for (keywords, _) in bounded_integers() {
            let schema = schema_with(integer_with(&keywords));
            let named = named(&schema, sized).expect("expected a type to be named");
            let property_of = |document_type: &DocumentType| {
                document_type
                    .properties()
                    .get("n")
                    .expect("expected the property")
                    .clone()
            };
            let built_before = built(&schema, sized, before).expect("expected to build at 15");
            let built_named = built(&named, sized, latest).expect("expected to build at 16");
            assert_eq!(
                property_of(&built_named),
                property_of(&built_before),
                "{keywords}, sized: {sized}"
            );
            // The same schema as it was is still read at 16 as before, for the contracts a
            // node keeps as JSON schemas
            let built_as_it_was = built(&schema, sized, latest).expect("expected to build at 16");
            assert_eq!(
                property_of(&built_as_it_was),
                property_of(&built_before),
                "{keywords}, sized: {sized}"
            );
            // A name is no type before protocol version 16
            built(&named, sized, before)
                .expect_err("expected a schema naming an integer type to be refused at 15");
        }
    }
}

/// A name is the type, whatever the contract's `sizedIntegerTypes` says.
#[test]
fn should_build_a_named_type_whatever_the_contract_sizes() {
    let schema = schema_with(platform_value!({ "type": "u16", "position": 1 }));
    for sized in [true, false] {
        let document_type =
            built(&schema, sized, PlatformVersion::latest()).expect("expected to build");
        assert_eq!(
            document_type.properties()["n"].property_type,
            DocumentPropertyType::U16
        );
    }
}

#[test]
fn should_name_a_key_id_u32_whatever_the_contract_sizes() {
    let key_id = platform_value!({
        "type": "integer",
        "minimum": 0,
        "maximum": 4294967295u64,
        "position": 1,
        "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" },
    });
    for sized in [true, false] {
        let named = named(&schema_with(key_id.clone()), sized).expect("expected a name");
        assert_eq!(type_of_n(&named), "u32", "sized: {sized}");
    }
}

#[test]
fn should_name_what_a_document_type_stores_at_any_depth() {
    let schema = schema_with(platform_value!({
        "type": "object",
        "properties": {
            "inner": {
                "type": "object",
                "properties": {
                    "deep": { "type": "integer", "minimum": 0, "maximum": 9, "position": 0 },
                },
                "additionalProperties": false,
                "position": 0,
            },
            "list": {
                "type": "array",
                "items": { "type": "integer", "minimum": -5, "maximum": 5 },
                "maxItems": 4,
                "position": 1,
            },
        },
        "additionalProperties": false,
        "position": 1,
    }));
    let named = named(&schema, true).expect("expected types to be named");
    let type_at = |path: &str| {
        named
            .get_value_at_path(path)
            .expect("expected a type")
            .to_text()
            .expect("expected text")
    };
    assert_eq!(
        type_at("properties.n.properties.inner.properties.deep.type"),
        "u8"
    );
    assert_eq!(type_at("properties.n.properties.list.items.type"), "i8");
}

/// A `contains` stores nothing, and an `enum`, a `const` or an example is a value, not a
/// schema: a `type` inside any of them is left as it is.
#[test]
fn should_leave_a_contains_and_the_values_of_a_schema_as_they_are() {
    let schema = schema_with(platform_value!({
        "type": "array",
        "items": { "type": "string", "maxLength": 5 },
        "maxItems": 4,
        "contains": { "type": "integer", "minimum": 0, "maximum": 9 },
        "examples": [{ "type": "integer" }],
        "position": 1,
    }));
    assert_eq!(named(&schema, true), None);

    let schema = schema_with(platform_value!({
        "type": "object",
        "properties": { "a": { "type": "string", "maxLength": 5, "position": 0 } },
        "additionalProperties": false,
        "const": { "type": "integer" },
        "enum": [{ "type": "integer" }],
        "position": 1,
    }));
    assert_eq!(named(&schema, true), None);
}

#[test]
fn should_name_the_definitions_of_a_contract() {
    let latest = PlatformVersion::latest();
    let schema_defs: BTreeMap<String, Value> = [
        (
            "amount".to_string(),
            platform_value!({ "type": "integer", "minimum": 0, "maximum": 1000 }),
        ),
        (
            "label".to_string(),
            platform_value!({ "type": "string", "maxLength": 5 }),
        ),
    ]
    .into_iter()
    .collect();
    let named = DocumentType::schema_defs_naming_integer_types(&schema_defs, true, latest)
        .expect("expected the integer types to be named")
        .expect("expected a type to be named");
    assert_eq!(
        named["amount"],
        platform_value!({ "type": "u16", "minimum": 0, "maximum": 1000 })
    );
    assert_eq!(named["label"], schema_defs["label"]);
    assert_eq!(
        DocumentType::schema_defs_naming_integer_types(&named, true, latest)
            .expect("expected the integer types to be named"),
        None
    );

    // A `type` written beside a `$ref` names the type of the definition the `$ref` names,
    // which the parser reads in the property's place
    let schema = schema_with(platform_value!({
        "$ref": "#/$defs/amount",
        "type": "integer",
        "position": 1,
    }));
    let named =
        DocumentType::schema_naming_integer_types(&schema, Some(&schema_defs), true, latest)
            .expect("expected the integer types to be named")
            .expect("expected a type to be named");
    assert_eq!(type_of_n(&named), "u16");
}

/// The parser reads the definition a `$ref` names in the property's place, by the
/// definition's own keywords: it follows no `$ref` the definition holds in turn. The
/// converter names the property and the definition the same way, so the type named is the
/// one stored.
#[test]
fn should_name_a_definition_by_its_own_keywords_and_follow_a_reference_one_step() {
    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let schema_defs: BTreeMap<String, Value> = [
        (
            "small".to_string(),
            platform_value!({ "type": "integer", "minimum": 0, "maximum": 10, "$ref": "#/$defs/any" }),
        ),
        ("any".to_string(), platform_value!({ "type": "integer" })),
    ]
    .into_iter()
    .collect();
    let schema = schema_with(platform_value!({ "$ref": "#/$defs/small", "position": 1 }));
    let build = |schema: &Value, schema_defs: &BTreeMap<String, Value>, version| {
        let config = DataContractConfig::default_for_version(version).expect("expected a config");
        DocumentType::try_from_schema(
            Identifier::new([1; 32]),
            1,
            config.version(),
            "note",
            schema.clone(),
            Some(schema_defs),
            &BTreeMap::new(),
            &config,
            false,
            &mut vec![],
            version,
        )
        .expect("expected the document type to build")
    };
    let stored_before = build(&schema, &schema_defs, version_15).properties()["n"]
        .property_type
        .clone();
    assert_eq!(stored_before, DocumentPropertyType::U8);

    let named_defs = DocumentType::schema_defs_naming_integer_types(&schema_defs, true, latest)
        .expect("expected the integer types to be named")
        .expect("expected a type to be named");
    assert_eq!(named_defs["small"].get_str("type").expect("a type"), "u8");
    assert_eq!(named_defs["any"].get_str("type").expect("a type"), "i64");
    assert_eq!(
        build(&schema, &named_defs, latest).properties()["n"].property_type,
        stored_before
    );
}

#[test]
fn should_refuse_bounds_no_type_is_read_from() {
    let schema = schema_with(platform_value!({ "type": "integer", "minimum": 1.5, "position": 1 }));
    DocumentType::schema_naming_integer_types(&schema, None, true, PlatformVersion::latest())
        .expect_err("expected no type to be read from a bound with a fraction");
    // A contract that does not size its integers never read the bound
    assert_eq!(
        type_of_n(&named(&schema, false).expect("expected a type to be named")),
        "i64"
    );
}
