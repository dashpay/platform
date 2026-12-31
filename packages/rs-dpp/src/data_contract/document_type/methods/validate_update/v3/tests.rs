//! Generation 3 of the document type update check: the typed rules for two types held as
//! definitions, and for a type held as a definition against one held as a schema that reads
//! as a definition; generation 2 for every other pair.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::serialized_version::test_storage::contract_of_schemas;
use crate::data_contract::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use serde_json::{json, Value as JsonValue};

/// The version the updated contract has.
const NEW_CONTRACT_VERSION: u32 = 2;

/// A document type of a text of at most `max_length` and, with `with_tag`, a second property.
fn note(max_length: u32, with_tag: bool) -> JsonValue {
    let mut note = json!({
        "type": "object",
        "properties": {
            "text": { "type": "string", "maxLength": max_length, "position": 0 },
        },
        "required": ["text"],
        "additionalProperties": false,
    });
    if with_tag {
        note["properties"]["tag"] = json!({ "type": "string", "maxLength": 8, "position": 1 });
    }
    note
}

/// A contract of the one document type `note`, at `version`, held as schemas.
fn held_as_schemas(note: JsonValue, version: u32) -> DataContract {
    contract_of_schemas(61, version, json!({ "note": note }), None, true)
        .expect("expected the contract to build from its schema")
}

/// The same contract held as the definition its schema reads as.
fn held_as_definitions(note: JsonValue, version: u32) -> DataContract {
    let contract = held_as_schemas(note, version)
        .holding_definitions(PlatformVersion::latest())
        .expect("expected the schema to read as a definition");
    assert!(contract.is_held_as_definitions());
    contract
}

/// A result of the check as it prints, to compare two of them.
fn shown(result: Result<SimpleConsensusValidationResult, ProtocolError>) -> String {
    format!("{result:?}")
}

fn is_accepted(result: &Result<SimpleConsensusValidationResult, ProtocolError>) -> bool {
    result.as_ref().is_ok_and(|result| result.is_valid())
}

fn is_refused(result: &Result<SimpleConsensusValidationResult, ProtocolError>) -> bool {
    result.as_ref().is_ok_and(|result| !result.is_valid())
}

/// The updates tried: one that adds an optional property, which is admitted, and one that
/// lowers a `maxLength`, which is refused.
fn updates() -> [(&'static str, JsonValue, bool); 2] {
    [
        ("an optional property added", note(100, true), true),
        ("a maxLength lowered", note(99, false), false),
    ]
}

/// The latest protocol version selects generation 4, which runs generation 3 first and then
/// compares the permissions, so the updates below reach generation 3 there.
#[test]
fn should_reach_generation_3_at_the_latest_protocol_version() {
    assert_eq!(
        PlatformVersion::latest()
            .dpp
            .validation
            .document_type
            .validate_update,
        4
    );
    assert_eq!(
        PlatformVersion::get(15)
            .expect("expected protocol version 15")
            .dpp
            .validation
            .document_type
            .validate_update,
        2
    );
}

/// Two document types held as definitions are judged by the typed rules: the check gives what
/// `validate_update_from_definitions` gives for them, an admitted update and a refused one.
#[test]
fn should_judge_two_document_types_held_as_definitions_by_the_typed_rules() {
    let platform_version = PlatformVersion::latest();
    let old_contract = held_as_definitions(note(100, false), 1);
    let old = old_contract.document_types()["note"].as_ref();
    let old_definition = old.definition().expect("expected a held definition");
    for (case, new_note, admitted) in updates() {
        let new_contract = held_as_definitions(new_note, NEW_CONTRACT_VERSION);
        let new = new_contract.document_types()["note"].as_ref();
        let new_definition = new.definition().expect("expected a held definition");

        let result = old.validate_update(new, NEW_CONTRACT_VERSION, platform_version);
        assert_eq!(is_accepted(&result), admitted, "{case}: {result:?}");
        assert_eq!(is_refused(&result), !admitted, "{case}: {result:?}");
        assert_eq!(
            shown(result),
            shown(old.validate_update_from_definitions(
                old_definition,
                new,
                new_definition,
                NEW_CONTRACT_VERSION,
            )),
            "{case}"
        );
        // Judged from the definitions, with no schema written back
        assert!(!old_contract.has_written_back_schema(), "{case}");
        assert!(!new_contract.has_written_back_schema(), "{case}");
    }
}

/// A document type held as a definition against a new one held as a schema, as a client
/// holds a type it fetched and one it built from JSON: the new type is read as the definition
/// its schema declares, and the two are judged by the typed rules. The verdict is the one the
/// same pair gets held as definitions, and the type judged keeps its definition unwritten,
/// where generation 2 would write its schema back to compare the two schemas.
#[test]
fn should_judge_a_definition_against_a_schema_that_reads_as_one_by_the_typed_rules() {
    let platform_version = PlatformVersion::latest();
    for (case, new_note, admitted) in updates() {
        let old_contract = held_as_definitions(note(100, false), 1);
        let old = old_contract.document_types()["note"].as_ref();
        let as_schema = held_as_schemas(new_note.clone(), NEW_CONTRACT_VERSION);
        let new = as_schema.document_types()["note"].as_ref();
        assert!(old.definition().is_some() && new.definition().is_none());
        let as_definition = held_as_definitions(new_note, NEW_CONTRACT_VERSION);

        let result = old.validate_update(new, NEW_CONTRACT_VERSION, platform_version);
        assert_eq!(is_accepted(&result), admitted, "{case}: {result:?}");
        assert_eq!(is_refused(&result), !admitted, "{case}: {result:?}");
        assert_eq!(
            shown(result),
            shown(old.validate_update(
                as_definition.document_types()["note"].as_ref(),
                NEW_CONTRACT_VERSION,
                platform_version,
            )),
            "{case}"
        );
        // Judged from its definition: generation 2 reads its schema, which writes it back
        assert!(!old_contract.has_written_back_schema(), "{case}");
        let by_generation_2 = held_as_definitions(note(100, false), 1);
        by_generation_2.document_types()["note"]
            .as_ref()
            .validate_update_v2(new, NEW_CONTRACT_VERSION, platform_version)
            .expect("expected generation 2 to judge the pair");
        assert!(by_generation_2.has_written_back_schema(), "{case}");
    }
}

/// A new document type whose schema reads as no definition, here for a keyword no definition
/// holds, is one no transition carries. Against a type held as a definition it is left to
/// generation 2, which gives its verdict on the schemas.
#[test]
fn should_leave_a_schema_that_reads_as_no_definition_to_generation_2() {
    let platform_version = PlatformVersion::latest();
    let old_contract = held_as_definitions(note(100, false), 1);
    let old = old_contract.document_types()["note"].as_ref();
    let mut unread = note(100, true);
    unread["properties"]["tag"]["notAKeyword"] = json!(1);
    let new_contract = contract_of_schemas(
        61,
        NEW_CONTRACT_VERSION,
        json!({ "note": unread }),
        None,
        false,
    )
    .expect("expected the contract to load from its schema");
    assert!(new_contract.holding_definitions(platform_version).is_none());
    let new = new_contract.document_types()["note"].as_ref();

    let dispatched = old.validate_update(new, NEW_CONTRACT_VERSION, platform_version);
    // A verdict, not an error both calls would share
    assert!(dispatched.is_ok(), "{dispatched:?}");
    // Generation 2 reads the stored type's schema, which writes it back from its definition;
    // the typed rules write none
    assert!(old_contract.has_written_back_schema());

    let judged_directly = held_as_definitions(note(100, false), 1);
    let direct = judged_directly.document_types()["note"]
        .as_ref()
        .validate_update_v2(new, NEW_CONTRACT_VERSION, platform_version);
    assert!(direct.is_ok(), "{direct:?}");
    assert_eq!(shown(dispatched), shown(direct));
}

/// A document type held as a schema, of a contract stored before protocol version 16, against
/// one held as a definition, and two held as schemas, are judged by generation 2: the check
/// gives its result, for an admitted update and a refused one.
#[test]
fn should_judge_a_document_type_held_as_a_schema_by_generation_2() {
    let platform_version = PlatformVersion::latest();
    type Held = fn(JsonValue, u32) -> DataContract;
    for (forms, old_held, new_held) in [
        (
            "a schema against a definition",
            held_as_schemas as Held,
            held_as_definitions as Held,
        ),
        (
            "a schema against a schema",
            held_as_schemas as Held,
            held_as_schemas as Held,
        ),
    ] {
        let old_contract = old_held(note(100, false), 1);
        let old = old_contract.document_types()["note"].as_ref();
        for (case, new_note, admitted) in updates() {
            let new_contract = new_held(new_note, NEW_CONTRACT_VERSION);
            let new = new_contract.document_types()["note"].as_ref();
            assert!(old.definition().is_none(), "{forms}");

            let result = old.validate_update(new, NEW_CONTRACT_VERSION, platform_version);
            assert_eq!(
                is_accepted(&result),
                admitted,
                "{forms}, {case}: {result:?}"
            );
            assert_eq!(
                is_refused(&result),
                !admitted,
                "{forms}, {case}: {result:?}"
            );
            assert_eq!(
                shown(result),
                shown(old.validate_update_v2(new, NEW_CONTRACT_VERSION, platform_version)),
                "{forms}, {case}"
            );
        }
    }
}
