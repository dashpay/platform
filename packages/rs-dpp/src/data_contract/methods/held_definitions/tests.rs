//! Whether two contracts are the same contract, in the forms they are held in.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::document_type::write_backs;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::test_storage::contract_of_schemas;
use crate::data_contract::DataContract;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use serde_json::{json, Value as JsonValue};

/// A contract of one document type `note` whose property `author` is `author`, held as
/// schemas.
fn note_contract(author: JsonValue) -> DataContract {
    let mut author = author;
    author["position"] = json!(1);
    contract_of_schemas(
        60,
        1,
        json!({
            "note": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "maxLength": 100, "position": 0 },
                    "author": author,
                },
                "required": ["text"],
                "additionalProperties": false,
            }
        }),
        None,
        true,
    )
    .expect("expected the contract to build from its schemas")
}

/// The property type shorthand of an identifier.
fn identifier_shorthand() -> JsonValue {
    json!({ "type": "identifier" })
}

/// The long form the shorthand of an identifier stands for.
fn identifier_long_form() -> JsonValue {
    json!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier",
    })
}

/// Two contracts held as schemas are the same contract when they are equal, and only then.
/// Read as definitions, a property type shorthand and its long form are one declaration, and
/// two contracts that differ in nothing else would be taken for the same contract: they are
/// not, as the schemas each holds are not the same.
#[test]
fn should_tell_two_contracts_held_as_schemas_apart_by_how_a_property_type_is_written() {
    let platform_version = PlatformVersion::latest();
    let short = note_contract(identifier_shorthand());
    let long = note_contract(identifier_long_form());
    assert!(!short.is_held_as_definitions() && !long.is_held_as_definitions());
    assert_ne!(short, long);

    assert!(!short.declares_the_same_as(&long, platform_version));
    assert!(!long.declares_the_same_as(&short, platform_version));

    // The two read as the same definitions, which is why they are not compared as them
    let short_as_definitions = short
        .holding_definitions(platform_version)
        .expect("expected the shorthand to read as a definition");
    let long_as_definitions = long
        .holding_definitions(platform_version)
        .expect("expected the long form to read as a definition");
    assert_eq!(short_as_definitions, long_as_definitions);
}

/// A contract is the same contract as its clone, held as schemas or as definitions.
#[test]
fn should_take_a_contract_and_its_clone_for_the_same_contract() {
    let platform_version = PlatformVersion::latest();
    for author in [identifier_shorthand(), identifier_long_form()] {
        let contract = note_contract(author);
        assert!(contract.declares_the_same_as(&contract.clone(), platform_version));
        let as_definitions = contract
            .holding_definitions(platform_version)
            .expect("expected the schemas to read as definitions");
        assert!(as_definitions.is_held_as_definitions());
        assert!(as_definitions.declares_the_same_as(&as_definitions.clone(), platform_version));
    }
}

/// A contract held as schemas and the same contract held as definitions are never equal as
/// held, and are the same contract: the schemas of the one are read as definitions to compare
/// them, whichever of the two is asked. One that differs in what it declares is another
/// contract in either form.
#[test]
fn should_take_a_contract_held_as_schemas_and_as_definitions_for_the_same_contract() {
    let platform_version = PlatformVersion::latest();
    let as_schemas = note_contract(identifier_shorthand());
    let as_definitions = as_schemas
        .holding_definitions(platform_version)
        .expect("expected the schemas to read as definitions");
    assert!(!as_schemas.is_held_as_definitions() && as_definitions.is_held_as_definitions());
    assert_ne!(as_schemas, as_definitions);

    assert!(as_schemas.declares_the_same_as(&as_definitions, platform_version));
    assert!(as_definitions.declares_the_same_as(&as_schemas, platform_version));
    assert!(!as_definitions.has_written_back_schema());

    let other = note_contract(json!({ "type": "string", "maxLength": 32 }));
    let other_as_definitions = other
        .holding_definitions(platform_version)
        .expect("expected the schemas to read as definitions");
    assert!(!as_schemas.declares_the_same_as(&other, platform_version));
    assert!(!as_schemas.declares_the_same_as(&other_as_definitions, platform_version));
    assert!(!as_definitions.declares_the_same_as(&other, platform_version));
    assert!(!as_definitions.declares_the_same_as(&other_as_definitions, platform_version));
}

/// A contract of two document types, `note` and `comment`, whose `author` properties take
/// their declaration from the contract's `$defs`, with `note`'s text of at most
/// `max_length`, held as schemas.
fn contract_of_two_types(max_length: u32) -> DataContract {
    contract_of_schemas(
        62,
        1,
        json!({ "note": two_type_note(max_length), "comment": two_type_note(50) }),
        Some(json!({ "author": { "type": "string", "maxLength": 32 } })),
        true,
    )
    .expect("expected the contract to build from its schemas")
}

/// A document type of [`contract_of_two_types`].
fn two_type_note(max_length: u32) -> JsonValue {
    json!({
        "type": "object",
        "properties": {
            "text": { "type": "string", "maxLength": max_length, "position": 0 },
            "author": { "$ref": "#/$defs/author", "position": 1 },
        },
        "required": ["text"],
        "additionalProperties": false,
    })
}

/// `contract` with its `note` replaced by `note`, held as a schema, as a client replaces one
/// document type of a contract it holds.
fn with_note_as_a_schema(contract: &DataContract, note: JsonValue) -> DataContract {
    let mut contract = contract.clone();
    contract
        .set_document_schema(
            "note",
            Value::from(note),
            true,
            &mut vec![],
            PlatformVersion::latest(),
        )
        .expect("expected the schema to replace the document type");
    contract
}

/// A contract can hold one document type as a schema beside another held as a definition, as
/// a client that replaces one schema of a contract it fetched does. It is compared by the
/// form each part is held in: the same contract as the one held wholly as definitions, and as
/// the one held wholly as schemas, whichever of the two is asked, when the replaced schema
/// declares what the definition did. A schema that declares something else, or any other
/// field that differs, makes it another contract. Nothing is written back to compare them.
#[test]
fn should_compare_a_contract_of_mixed_forms_by_the_form_each_part_is_held_in() {
    let platform_version = PlatformVersion::latest();
    let as_schemas = contract_of_two_types(100);
    let as_definitions = as_schemas
        .holding_definitions(platform_version)
        .expect("expected the schemas to read as definitions");
    assert!(as_definitions.is_held_as_definitions());

    // `note` as a schema, `comment` and the `$defs` as definitions
    let mixed = with_note_as_a_schema(&as_definitions, two_type_note(100));
    assert!(mixed.document_types()["note"].definition().is_none());
    assert!(mixed.document_types()["comment"].definition().is_some());
    assert!(mixed.definitions().is_some());
    assert!(!mixed.is_held_as_definitions());
    assert_ne!(mixed, as_definitions);
    assert_ne!(mixed, as_schemas);

    let before = write_backs();
    for other in [&as_definitions, &as_schemas] {
        assert!(mixed.declares_the_same_as(other, platform_version));
        assert!(other.declares_the_same_as(&mixed, platform_version));
    }
    assert!(mixed.declares_the_same_as(&mixed.clone(), platform_version));
    assert_eq!(write_backs(), before);

    // The replaced schema declares something else
    let changed = with_note_as_a_schema(&as_definitions, two_type_note(99));
    let before = write_backs();
    for other in [&as_definitions, &as_schemas, &mixed] {
        assert!(!changed.declares_the_same_as(other, platform_version));
        assert!(!other.declares_the_same_as(&changed, platform_version));
    }
    assert_eq!(write_backs(), before);

    // Another field differs: the version, and the `$defs`
    let mut bumped = mixed.clone();
    bumped.set_version(2);
    let other_defs = contract_of_schemas(
        62,
        1,
        json!({ "note": two_type_note(100), "comment": two_type_note(50) }),
        Some(json!({ "author": { "type": "string", "maxLength": 33 } })),
        true,
    )
    .expect("expected the contract to build from its schemas");
    for other in [&bumped, &other_defs] {
        assert!(!mixed.declares_the_same_as(other, platform_version));
        assert!(!other.declares_the_same_as(&mixed, platform_version));
        assert!(!as_definitions.declares_the_same_as(other, platform_version));
    }
    // A document type the other contract lacks
    let fewer = contract_of_schemas(
        62,
        1,
        json!({ "note": two_type_note(100) }),
        Some(json!({ "author": { "type": "string", "maxLength": 32 } })),
        true,
    )
    .expect("expected the contract to build from its schemas");
    assert!(!mixed.declares_the_same_as(&fewer, platform_version));
    assert!(!fewer.declares_the_same_as(&mixed, platform_version));
}
