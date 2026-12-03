//! Whether two contracts are the same contract, in the forms they are held in.

use crate::data_contract::serialized_version::test_storage::contract_of_schemas;
use crate::data_contract::DataContract;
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
