use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::{ContestedIndexFieldMatch, DocumentTypeRef};
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use platform_version::version::PlatformVersion;
use serde_json::{json, Map, Value};

/// A contract of so many document types that refer to one definition of so many properties.
fn contract_of_types(types: usize, properties: usize) -> DataContract {
    let shared: Map<String, Value> = (0..properties)
        .map(|position| {
            let property = json!({ "type": "i64", "position": position });
            (format!("p{position}"), property)
        })
        .collect();
    let document_type = json!({
        "type": "object",
        "properties": { "part": { "$ref": "#/$defs/shared", "position": 0 } },
        "additionalProperties": false,
    });
    contract(
        (0..types)
            .map(|index| (format!("type{index}"), document_type.clone()))
            .collect(),
        json!({
            "shared": { "type": "object", "properties": shared, "additionalProperties": false },
        }),
    )
}

/// A contract that is held as schemas.
fn contract(document_schemas: Map<String, Value>, schema_defs: Value) -> DataContract {
    let id = "11111111111111111111111111111111";
    let contract = json!({
        "$formatVersion": "1",
        "id": id,
        "ownerId": id,
        "version": 1,
        "config": {
            "$formatVersion": "1",
            "canBeDeleted": false,
            "readonly": false,
            "keepsHistory": false,
            "documentsKeepHistoryContractDefault": false,
            "documentsMutableContractDefault": true,
            "documentsCanBeDeletedContractDefault": true,
            "sizedIntegerTypes": true,
        },
        "documentSchemas": document_schemas,
        "schemaDefs": schema_defs,
    });
    DataContract::from_json(contract, true, PlatformVersion::latest())
        .expect("the contract should register")
}

fn held_as_definitions(contract: &DataContract) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let definitions = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        contract,
        platform_version,
    )
    .expect("the contract should convert");
    let contract =
        DataContract::try_from_platform_versioned(definitions, true, &mut vec![], platform_version)
            .expect("the contract should register");
    assert!(contract.is_held_as_definitions());
    contract
}

fn cost(contract: &DataContract) -> u64 {
    contract
        .cost_to_build(PlatformVersion::latest())
        .expect("the cost should be known")
}

fn stored(contract: &DataContract) -> Vec<u8> {
    contract
        .serialize_to_storage_bytes(PlatformVersion::latest())
        .expect("the contract should serialize")
}

#[test]
fn should_count_a_shared_definition_for_each_type_that_refers_to_it() {
    let costs = &PlatformVersion::latest().fee_version.processing;
    let [two, three, four] =
        [2, 3, 4].map(|types| held_as_definitions(&contract_of_types(types, 100)));
    let for_a_type = cost(&three) - cost(&two);
    assert_eq!(cost(&four) - cost(&three), for_a_type);
    assert_eq!(
        cost(&two),
        2 * for_a_type + costs.build_data_contract_processing_cost
    );

    // Of a type that says little more than where its definition is, the state holds a few bytes.
    let stored_for_a_type = (stored(&four).len() - stored(&three).len()) as u64;
    assert!(for_a_type > 5 * stored_for_a_type * costs.build_definition_byte_processing_cost);
}

#[test]
fn should_count_a_contract_that_is_held_as_schemas() {
    let contract = contract_of_types(3, 100);
    assert!(!contract.is_held_as_definitions());
    let as_definitions = held_as_definitions(&contract);
    assert!(cost(&contract) >= cost(&as_definitions));
}

/// Check tx reserves this much for a contract it does not read.
#[test]
fn should_never_cost_more_than_a_contract_that_expands_as_far_as_one_may() {
    let mut platform_version = PlatformVersion::latest().clone();
    let contract = held_as_definitions(&contract_of_types(3, 100));
    let cost = cost(&contract);
    assert!(cost < DataContract::max_cost_to_build(&platform_version));

    platform_version.system_limits.max_expanded_definitions_size = Some(100);
    let most = DataContract::max_cost_to_build(&platform_version);
    assert!(most < cost);
    let capped = contract
        .cost_to_build(&platform_version)
        .expect("the cost should be known");
    assert_eq!(capped, most);
}

/// A contract is read far more often than it is registered.
#[test]
fn should_leave_contested_patterns_to_their_first_match_when_a_stored_contract_is_read() {
    let schema = json!({
        "type": "object",
        "documentsMutable": false,
        "properties": { "label": { "type": "string", "maxLength": 63, "position": 0 } },
        "required": ["label"],
        "indices": [{
            "name": "byLabel",
            "properties": [{ "label": "asc" }],
            "unique": true,
            "contested": {
                "fieldMatches": [{ "field": "label", "regexPattern": "^[a-z]+$" }],
                "resolution": 0,
            },
        }],
        "additionalProperties": false,
    });
    let contract = held_as_definitions(&contract(
        [("name".to_string(), schema)].into_iter().collect(),
        Value::Null,
    ));
    let read = DataContract::versioned_deserialize_trusted(
        &stored(&contract),
        false,
        PlatformVersion::latest(),
    )
    .expect("the contract should be read");
    assert!(read.is_held_as_definitions());

    let pattern = |document_type: DocumentTypeRef| {
        let index = &document_type.indexes()["byLabel"];
        let contested = index
            .contested_index
            .as_ref()
            .expect("the index is contested");
        let ContestedIndexFieldMatch::Regex(pattern) = &contested.field_matches["label"] else {
            panic!("the index matches a pattern");
        };
        pattern.clone()
    };
    let pattern = pattern(
        read.document_type_for_name("name")
            .expect("the document type should be there"),
    );
    assert!(!pattern.is_compiled());
    assert!(pattern.is_match("dash") && !pattern.is_match("DASH"));
}

#[test]
fn should_count_a_shared_pattern_for_each_document_type() {
    let named = |position: usize| json!({ "type": "string", "maxLength": 8, "pattern": "^[a-z]+$", "position": position });
    let document_type = json!({
        "type": "object",
        "properties": {
            "own": named(0),
            "shared": { "$ref": "#/$defs/name", "position": 1 },
            "plain": { "type": "string", "maxLength": 8, "position": 2 },
        },
        "additionalProperties": false,
    });
    let mut shared = named(0);
    shared
        .as_object_mut()
        .expect("the definition is an object")
        .remove("position");
    let document_types = ["first", "second", "third"]
        .map(|name| (name.to_string(), document_type.clone()))
        .into_iter()
        .collect();
    let contract = contract(document_types, json!({ "name": shared }));
    assert_eq!(contract.count_patterns(), 6);
    assert_eq!(held_as_definitions(&contract).count_patterns(), 6);
}
