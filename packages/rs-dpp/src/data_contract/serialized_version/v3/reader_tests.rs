//! The readers of a contract that is not parsed yet give a contract in format version 3 the
//! answer they give the schemas its definitions write back to, and an update carrying format
//! version 3 is judged as one carrying the schemas.

use super::tests::{every_contract, with_definitions, with_schemas};
use super::DataContractInSerializationFormatV3;
use crate::block::block_info::BlockInfo;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::{
    schemas_written, DocumentTypeDefinition, DocumentTypeDefinitionV0, SchemaDefinitions,
};
use crate::data_contract::document_type::schema::MemberPositionOrderError;
use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
use crate::data_contract::serialized_version::reader_parity::{
    answers, written_back, ReaderAnswers,
};
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use serde_json::{json, Value as JsonValue};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// What one reader answered across a set of contracts.
#[derive(Default, Debug, PartialEq)]
struct Tally {
    contracts: usize,
    required_since: usize,
    moderator_abilities: usize,
    /// The refusals of each declaration of `moderation_declarations`.
    moderation_refusals: Vec<usize>,
    charging_moderators: usize,
    member_position_order: usize,
    pattern_refusals: Vec<usize>,
    with_patterns: usize,
}

impl Tally {
    fn add(&mut self, answers: &ReaderAnswers) {
        self.contracts += 1;
        self.required_since += usize::from(answers.required_since.is_some());
        self.moderator_abilities += usize::from(answers.has_document_type_with_moderator_abilities);
        self.moderation_refusals.resize(
            answers.moderation.len().max(self.moderation_refusals.len()),
            0,
        );
        for (count, errors) in self.moderation_refusals.iter_mut().zip(&answers.moderation) {
            *count += usize::from(!errors.is_empty());
        }
        self.charging_moderators += usize::from(answers.charging_moderators.is_some());
        self.member_position_order += usize::from(answers.member_position_order.is_some());
        self.pattern_refusals
            .resize(answers.patterns.len().max(self.pattern_refusals.len()), 0);
        for (count, errors) in self.pattern_refusals.iter_mut().zip(&answers.patterns) {
            *count += usize::from(!errors.is_empty());
        }
        self.with_patterns += usize::from(answers.pattern_walk.iter().any(|found| {
            found.contains("(\"pattern\", ") || found.contains("(\"regexPattern\", ")
        }));
    }
}

/// The answers to `format`, a contract in format version 3, after checking they are those to
/// the schemas its definitions write back to.
fn parity(origin: &str, format: &DataContractInSerializationFormat) -> ReaderAnswers {
    let from_definitions = answers(format);
    let from_schemas = answers(&written_back(format));
    assert_eq!(
        from_definitions, from_schemas,
        "{origin}: the readers answer the definitions otherwise than the schemas they write"
    );
    from_definitions
}

/// Every system contract and every contract of the corpus: each reader answers its definitions
/// as the schemas they write back to, and the contract costs what it costs in format version 1.
#[test]
fn should_answer_every_reader_from_definitions_as_from_the_schemas_they_write_back() {
    let latest = PlatformVersion::latest();
    let mut tally = Tally::default();
    for (origin, contract) in every_contract() {
        let format = with_definitions(&origin, &contract);
        let answers = parity(&origin, &format);
        assert_eq!(
            answers.registration_cost,
            with_schemas(&origin, &contract)
                .registration_cost(latest)
                .expect("expected a registration cost"),
            "{origin}: format version 3 costs otherwise than format version 1"
        );
        tally.add(&answers);
    }
    // No contract of the network declares moderation, `requiredSince` or action fees: the
    // tests below reach those readers' answers. The system contracts are those of the latest
    // protocol version, which has the key exchange contract and no token market contract
    assert_eq!(
        tally,
        Tally {
            contracts: 761,
            required_since: 0,
            moderator_abilities: 0,
            moderation_refusals: vec![761, 8, 761, 761, 761, 761],
            charging_moderators: 0,
            member_position_order: 2,
            pattern_refusals: vec![0, 0, 0],
            with_patterns: 64,
        },
        "the counts of the corpus"
    );
}

/// A contract in format version 3 of the document types `schemas` and the `$defs` `defs`, read
/// as definitions.
fn definitions_of(
    schemas: JsonValue,
    defs: Option<JsonValue>,
) -> DataContractInSerializationFormat {
    let platform_version = PlatformVersion::latest();
    let JsonValue::Object(schemas) = schemas else {
        panic!("expected document types");
    };
    let document_definitions = schemas
        .into_iter()
        .map(|(name, schema)| {
            let definition =
                DocumentTypeDefinition::try_from_schema(&Value::from(schema), platform_version)
                    .unwrap_or_else(|error| panic!("{name} does not read: {error}"));
            (name, definition)
        })
        .collect();
    let definitions = defs.map(|defs| {
        let JsonValue::Object(defs) = defs else {
            panic!("expected definitions");
        };
        let defs: BTreeMap<String, Value> = defs
            .into_iter()
            .map(|(name, schema)| (name, Value::from(schema)))
            .collect();
        SchemaDefinitions::try_from_schema_defs(&defs, platform_version)
            .unwrap_or_else(|error| panic!("`$defs` do not read: {error}"))
    });
    DataContractInSerializationFormatV3 {
        id: Identifier::from([7; 32]),
        config: DataContractConfig::default_for_version(platform_version)
            .expect("expected a config"),
        version: 1,
        owner_id: Identifier::from([8; 32]),
        definitions,
        document_definitions,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: Default::default(),
        tokens: Default::default(),
        keywords: vec![],
        description: None,
    }
    .into()
}

/// A document type of `properties`.
fn document_type(properties: JsonValue) -> JsonValue {
    json!({ "type": "object", "properties": properties, "additionalProperties": false })
}

/// A string property at `position`.
fn text(position: u64) -> JsonValue {
    json!({ "type": "string", "maxLength": 63, "position": position })
}

/// An object property at `position`, of `members`.
fn object(position: u64, members: JsonValue) -> JsonValue {
    json!({
        "type": "object",
        "properties": members,
        "additionalProperties": false,
        "position": position
    })
}

fn message_of(error: &MemberPositionOrderError) -> &str {
    match error {
        MemberPositionOrderError::ListedOutOfPositionOrder(message)
        | MemberPositionOrderError::AddedBeforeExistingMembers(message) => message,
    }
}

fn refusal_messages(errors: &[ConsensusError]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

#[test]
fn should_find_a_required_since_after_creation_in_a_definition_as_in_its_schema() {
    let mut later = text(1);
    later["requiredSince"] = json!(2);
    let mut first = text(0);
    first["requiredSince"] = json!(1);
    let format = definitions_of(
        json!({ "note": document_type(json!({ "a": first.clone(), "b": later })) }),
        None,
    );
    assert_eq!(
        parity("requiredSince 2", &format).required_since,
        Some(("note".to_string(), "b".to_string(), 2))
    );
    let format = definitions_of(
        json!({ "note": document_type(json!({ "a": first })) }),
        None,
    );
    assert_eq!(parity("requiredSince 1", &format).required_since, None);
    // A member of an object is not read
    let mut nested = text(0);
    nested["requiredSince"] = json!(3);
    let format = definitions_of(
        json!({ "note": document_type(json!({ "o": object(0, json!({ "n": nested })) })) }),
        None,
    );
    assert_eq!(parity("nested requiredSince", &format).required_since, None);
}

#[test]
fn should_read_moderator_abilities_and_moderation_from_definitions_as_from_schemas() {
    let with_abilities = |abilities: JsonValue| {
        let mut schema = document_type(json!({ "status": text(0) }));
        schema["moderatorAbilities"] = abilities;
        schema
    };
    let format = definitions_of(
        json!({
            "deletable": with_abilities(json!({ "delete": true })),
            "fields": with_abilities(json!({ "changeFields": ["status"] })),
            "settled": with_abilities(json!({
                "delete": true,
                "deleteWithin": 60,
                "deleteSettled": { "approvals": 2 }
            })),
            "none": document_type(json!({ "status": text(0) })),
        }),
        None,
    );
    let answers = parity("moderated", &format);
    assert_eq!(
        answers.moderator_abilities,
        vec![
            ("deletable".to_string(), [true, false, false, true]),
            ("fields".to_string(), [false, false, true, true]),
            ("none".to_string(), [false, false, false, false]),
            ("settled".to_string(), [true, true, false, true]),
        ]
    );
    assert!(answers.has_document_type_with_moderator_abilities);
    // No list, with a type granting an ability: accepted
    assert!(answers.moderation[0].is_empty());
    // Every refusal of an elected declaration that reads the document types
    let refusals = answers
        .moderation
        .iter()
        .map(|errors| refusal_messages(errors))
        .collect::<Vec<_>>();
    for (index, expected) in [
        (1, "keeps fields only moderators write"),
        (2, "the type can not be deleted by moderators"),
        (3, "the type lists no field moderators write"),
        (5, "is not a document type of the contract"),
    ] {
        assert!(
            refusals[index].contains(expected),
            "{index}: {}",
            refusals[index]
        );
    }
    let format = definitions_of(
        json!({
            "settled": with_abilities(json!({
                "delete": true,
                "deleteWithin": 60,
                "deleteSettled": { "approvals": 2 }
            })),
        }),
        None,
    );
    let answers = parity("settled only", &format);
    assert!(
        refusal_messages(&answers.moderation[1]).contains("approve the deletion of a settled"),
        "{:?}",
        answers.moderation[1]
    );
    assert!(answers.moderation[2].is_empty());

    // No ability anywhere: a declaration with no list is refused
    let format = definitions_of(
        json!({ "none": document_type(json!({ "a": text(0) })) }),
        None,
    );
    let answers = parity("unmoderated", &format);
    assert!(!answers.has_document_type_with_moderator_abilities);
    assert!(refusal_messages(&answers.moderation[0]).contains("no document type gives"));
}

#[test]
fn should_find_a_document_type_charging_moderators_in_a_definition_as_in_its_schema() {
    let with_fees = |fees: JsonValue| {
        let mut schema = document_type(json!({ "a": text(0) }));
        schema["actionFees"] = fees;
        schema
    };
    let format = definitions_of(
        json!({
            "a": with_fees(json!({ "create": { "owner": 5 } })),
            "b": with_fees(json!({ "create": { "owner": 5, "moderators": 3 } })),
            "c": with_fees(json!({ "delete": { "moderators": 3 } })),
            // Refused by the rules of `actionFees`, so skipped
            "aa": with_fees(json!({ "create": { "owner": 0, "moderators": 0 } })),
        }),
        None,
    );
    assert_eq!(
        parity("charging", &format).charging_moderators,
        Some("b".to_string())
    );
    let format = definitions_of(
        json!({ "a": with_fees(json!({ "create": { "owner": 5 } })) }),
        None,
    );
    assert_eq!(parity("owner only", &format).charging_moderators, None);
}

#[test]
fn should_judge_member_order_in_definitions_as_in_their_schemas() {
    let mut missing = text(1);
    missing
        .as_object_mut()
        .expect("expected an object")
        .remove("position");
    let cycle_defs = json!({
        "a": object(0, json!({ "x": { "$ref": "#/$defs/b", "position": 0 } })),
        "b": object(0, json!({ "y": { "$ref": "#/$defs/a", "position": 0 } })),
    });
    let either = json!({ "type": ["string", "null"], "maxLength": 5 });
    let inner_defs = json!({
        "holder": object(0, json!({ "inner": object(0, json!({ "p": text(0), "q": text(2) })) })),
        "kinds": either,
    });
    for (label, members, defs, expected) in [
        (
            "consecutive",
            json!({ "p": text(0), "q": text(1) }),
            None,
            None,
        ),
        (
            "gap",
            json!({ "p": text(0), "q": text(2) }),
            None,
            Some("leaving a gap"),
        ),
        (
            "repeated",
            json!({ "p": text(0), "q": text(0) }),
            None,
            Some("as 'p' does"),
        ),
        (
            "reversed",
            json!({ "p": text(1), "q": text(0) }),
            None,
            Some("is listed before"),
        ),
        (
            "missing",
            json!({ "p": text(0), "q": missing.clone() }),
            None,
            Some("needs a position"),
        ),
        (
            "outside $defs",
            json!({ "p": { "$ref": "#/properties/x", "position": 0 } }),
            None,
            Some("points into its `$defs`"),
        ),
        (
            "to nothing",
            json!({ "p": { "$ref": "#/$defs/absent", "position": 0 } }),
            Some(json!({ "kinds": either })),
            Some("follows it to nothing"),
        ),
        (
            "to no property schema",
            json!({ "p": { "$ref": "#/$defs/kinds", "position": 0 } }),
            Some(json!({ "kinds": either })),
            Some("reaches no property schema"),
        ),
        (
            "to a keyword",
            json!({ "p": { "$ref": "#/$defs/kinds/maxLength", "position": 0 } }),
            Some(json!({ "kinds": either })),
            Some("reaches no property schema"),
        ),
        (
            "cycle",
            json!({ "p": { "$ref": "#/$defs/a", "position": 0 } }),
            Some(cycle_defs.clone()),
            Some("reaches the schema it is written in"),
        ),
        (
            "through members",
            json!({ "p": { "$ref": "#/$defs/holder/properties/inner", "position": 0 } }),
            Some(inner_defs.clone()),
            Some("takes its members from '#/$defs/holder/properties/inner'"),
        ),
        (
            "through members, dotted",
            json!({ "p": { "$ref": "#/$defs/holder.properties.inner", "position": 0 } }),
            Some(inner_defs.clone()),
            Some("leaving a gap"),
        ),
    ] {
        let format = definitions_of(
            json!({ "note": document_type(json!({ "o": object(0, members) })) }),
            defs,
        );
        let answer = parity(label, &format).member_position_order;
        match expected {
            None => assert_eq!(answer, None, "{label}"),
            Some(expected) => {
                let answer = answer.unwrap_or_else(|| panic!("{label}: expected a refusal"));
                assert!(
                    message_of(&answer).contains(expected),
                    "{label}: {answer:?}"
                );
            }
        }
    }
    // An object of `$defs` is judged too
    let format = definitions_of(
        json!({ "note": document_type(json!({ "a": text(0) })) }),
        Some(json!({ "gapped": object(0, json!({ "p": text(0), "q": text(5) })) })),
    );
    assert!(parity("defs", &format).member_position_order.is_some());
}

/// A `$ref` that leads into what a reference holds is not followed by the check of a
/// definition, which refuses it with its own reason; the schema check refuses it for what it
/// reaches. No `$ref` of a definition other than `#/$defs/<name>` registers.
#[test]
fn should_refuse_a_ref_into_a_reference_without_following_it() {
    let defs = json!({
        "owner": {
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
            "refersTo": { "type": "identity" }
        }
    });
    let members = json!({ "p": { "$ref": "#/$defs/owner/refersTo/type", "position": 0 } });
    let format = definitions_of(
        json!({ "note": document_type(json!({ "o": object(0, members) })) }),
        Some(defs),
    );
    let from_definitions = answers(&format).member_position_order;
    let from_schemas = answers(&written_back(&format)).member_position_order;
    assert!(
        from_definitions
            .as_ref()
            .is_some_and(|error| message_of(error).contains("follows a `$ref` through")),
        "{from_definitions:?}"
    );
    assert!(
        from_schemas
            .as_ref()
            .is_some_and(|error| message_of(error).contains("reaches no property schema")),
        "{from_schemas:?}"
    );
    // A `$ref` reaching the reference itself names one kind of target, a property schema with
    // nothing below it: accepted by both
    let defs = json!({
        "owner": {
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "refersTo": { "type": "identity" }
        }
    });
    let members = json!({ "p": { "$ref": "#/$defs/owner/refersTo", "position": 0 } });
    let format = definitions_of(
        json!({ "note": document_type(json!({ "o": object(0, members) })) }),
        Some(defs),
    );
    assert_eq!(parity("the reference", &format).member_position_order, None);
}

#[test]
fn should_cost_a_contract_from_its_definitions_as_from_its_schemas() {
    let latest = PlatformVersion::latest();
    let fees = &latest.fee_version.data_contract_registration;
    let mut schema = document_type(json!({ "a": text(0), "b": text(1) }));
    schema["indices"] = json!([
        { "name": "plain", "properties": [{ "a": "asc" }] },
        { "name": "unique", "properties": [{ "b": "asc" }], "unique": true },
        {
            "name": "contested",
            "properties": [{ "a": "asc" }, { "b": "asc" }],
            "unique": true,
            "contested": { "resolution": 0 }
        },
    ]);
    let format = definitions_of(json!({ "item": schema }), None);
    assert_eq!(
        parity("indexes", &format).registration_cost,
        fees.base_contract_registration_fee
            + fees.document_type_registration_fee
            + fees.document_type_base_non_unique_index_registration_fee
            + fees.document_type_base_unique_index_registration_fee
            + fees.document_type_base_contested_index_registration_fee
    );
    // A generation before format version 3 refuses it
    let before = PlatformVersion::get(14).expect("expected protocol version 14");
    assert!(matches!(
        format.registration_cost(before),
        Err(ProtocolError::NotSupported(_))
    ));
}

#[test]
fn should_find_and_bound_the_patterns_of_definitions_as_of_their_schemas() {
    let latest = PlatformVersion::latest();
    let most = usize::from(latest.system_limits.max_contract_schema_patterns);
    let long = format!(
        "^{}$",
        "a".repeat(usize::from(latest.system_limits.max_schema_pattern_bytes))
    );
    let with_pattern = |position: u64, pattern: &str| json!({ "type": "string", "maxLength": 63, "pattern": pattern, "position": position });
    let many: serde_json::Map<String, JsonValue> = (0..=most as u64)
        .map(|position| (format!("p{position}"), with_pattern(position, "^a$")))
        .collect();
    let mut contested = document_type(json!({ "label": text(0) }));
    contested["indices"] = json!([{
        "name": "byLabel",
        "properties": [{ "label": "asc" }],
        "unique": true,
        "contested": {
            "resolution": 0,
            "fieldMatches": [{ "field": "label", "regexPattern": "(" }]
        }
    }]);
    let mut keyed = document_type(json!({
        "patternProperties": object(0, json!({ "a": text(0) })),
    }));
    keyed["indices"] = json!([{ "name": "byPattern", "properties": [{ "pattern": "asc" }] }]);
    let mut finding = text(0);
    finding["refersTo"] = json!({
        "type": "permanentDocument",
        "documentType": "note",
        "findBy": { "pattern": "label" }
    });
    let mut literal = text(0);
    literal["enum"] = json!([{ "pattern": "(" }, "x"]);
    let mut regex = text(0);
    regex["format"] = json!("regex");
    let mut identified = with_pattern(0, "^a$");
    identified["$id"] = json!("#elsewhere");
    for (label, schemas, consensus, mempool_before) in [
        (
            "one",
            json!({ "a": document_type(json!({ "a": with_pattern(0, "^a$") })) }),
            None,
            None,
        ),
        (
            "too many",
            json!({ "a": document_type(JsonValue::Object(many)) }),
            Some("at most"),
            Some("at most"),
        ),
        (
            "too long",
            json!({ "a": document_type(json!({ "a": with_pattern(0, &long) })) }),
            Some("bytes long"),
            Some("bytes long"),
        ),
        (
            "field match",
            json!({ "a": contested }),
            Some("`regexPattern` `(`"),
            Some("`regexPattern` `(`"),
        ),
        (
            "literal",
            json!({ "a": document_type(json!({ "a": literal })) }),
            Some("`pattern` `(`"),
            Some("`pattern` `(`"),
        ),
        (
            "keyed",
            json!({ "a": keyed }),
            None,
            Some("`patternProperties`"),
        ),
        (
            "found by",
            json!({ "a": document_type(json!({ "a": finding })) }),
            None,
            None,
        ),
        (
            "regex format",
            json!({ "a": document_type(json!({ "a": regex })) }),
            None,
            Some("`format: regex`"),
        ),
        (
            "identified",
            json!({ "a": document_type(json!({ "a": identified })) }),
            None,
            Some("not a plain"),
        ),
    ] {
        let answers = parity(label, &definitions_of(schemas, None));
        let expect = |errors: &[ConsensusError], expected: Option<&str>| match expected {
            None => assert!(errors.is_empty(), "{label}: {errors:?}"),
            Some(expected) => assert!(
                refusal_messages(errors).contains(expected),
                "{label}: {errors:?}"
            ),
        };
        expect(&answers.patterns[0], consensus);
        expect(&answers.patterns[1], consensus);
        expect(&answers.patterns[2], mempool_before);
        if label == "found by" {
            assert!(
                answers.pattern_walk[0].contains(r#"("pattern", "label")"#),
                "{:?}",
                answers.pattern_walk
            );
        }
    }
    // A pattern in `$defs`, reached through `$ref`s, counted for each `$ref` before the rule
    let defs = json!({ "label": with_pattern(0, "^a$") });
    let referring: serde_json::Map<String, JsonValue> = (0..=most as u64)
        .map(|position| {
            (
                format!("p{position}"),
                json!({ "$ref": "#/$defs/label", "position": position }),
            )
        })
        .collect();
    let answers = parity(
        "referred",
        &definitions_of(
            json!({ "a": document_type(JsonValue::Object(referring)) }),
            Some(defs),
        ),
    );
    assert!(answers.patterns[0].is_empty());
    assert!(refusal_messages(&answers.patterns[2]).contains("for each `$ref` to it"));
}

// Updates across the change: a contract registered from schemas, updated by a transition
// carrying definitions.

/// A contract of `document_schemas` and `defs`, registered at `platform_version`.
fn registered(
    document_schemas: &JsonValue,
    defs: &JsonValue,
    version: u32,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let JsonValue::Object(document_schemas) = document_schemas else {
        panic!("expected document types");
    };
    let JsonValue::Object(defs) = defs else {
        panic!("expected definitions");
    };
    let format = DataContractInSerializationFormatV1 {
        id: Identifier::from([7; 32]),
        config: DataContractConfig::default_for_version(platform_version)?,
        version,
        owner_id: Identifier::from([8; 32]),
        schema_defs: Some(
            defs.iter()
                .map(|(name, schema)| (name.clone(), Value::from(schema.clone())))
                .collect(),
        ),
        document_schemas: document_schemas
            .iter()
            .map(|(name, schema)| (name.clone(), Value::from(schema.clone())))
            .collect(),
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: Default::default(),
        tokens: Default::default(),
        keywords: vec![],
        description: None,
    };
    DataContract::try_from_platform_versioned(format.into(), true, &mut vec![], platform_version)
}

/// `contract` as an update at the latest protocol version carries it, in format version 3, and
/// as it is built from that. Written by the writer of that format, which the conversion for a
/// transition delegates to: the conversion also refuses, for a client, a config generation a
/// network does not register, which many contracts of the corpus hold and which is not what
/// is judged here.
fn through_definitions(contract: &DataContract) -> Result<DataContract, ProtocolError> {
    let latest = PlatformVersion::latest();
    let format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
        contract, latest,
    )?;
    assert!(matches!(format, DataContractInSerializationFormat::V3(_)));
    DataContract::try_from_platform_versioned(format, true, &mut vec![], latest)
}

/// The errors of updating `old` to `new`.
fn update_errors(old: &DataContract, new: &DataContract) -> Vec<ConsensusError> {
    old.validate_update(new, &BlockInfo::default(), PlatformVersion::latest())
        .expect("expected the update to be judged")
        .errors
}

/// A document type written with the shorthands, an object, `$defs`, indexes, a reference and a
/// rule.
fn shorthand_contract() -> (JsonValue, JsonValue) {
    let schemas = json!({
        "note": {
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "properties": {
                "author": { "type": "identifier", "position": 0, "refersTo": { "type": "identity" } },
                "title": { "type": "string", "maxLength": 63, "position": 1 },
                "meta": {
                    "type": "object",
                    "position": 2,
                    "properties": {
                        "lang": { "type": "string", "maxLength": 8, "position": 0 },
                        "tag": { "$ref": "#/$defs/tag", "position": 1 }
                    },
                    "additionalProperties": false
                },
                "count": { "type": "u8", "minimum": 0, "maximum": 100, "position": 3 },
                "digest": { "type": "bytes", "size": 32, "position": 4 }
            },
            "required": ["author", "title", "$createdAt"],
            "indices": [
                { "name": "byAuthor", "properties": [{ "author": "asc" }] },
                { "name": "byTitle", "properties": [{ "title": "asc" }], "unique": true }
            ],
            "propertyConstraints": { "small": { "lessThanOrEqual": ["count", 50] } },
            "additionalProperties": false
        }
    });
    let defs = json!({ "tag": { "type": "string", "maxLength": 16 } });
    (schemas, defs)
}

/// An update at protocol version 16 carrying definitions is judged as the same update carrying
/// the schemas, for a contract registered from schemas with shorthands at 15 and at 16, and for
/// one registered from definitions at 16, which holds the schemas its definitions write back to.
#[test]
fn should_judge_an_update_carrying_definitions_as_one_carrying_schemas() {
    let latest = PlatformVersion::latest();
    let fifteen = PlatformVersion::get(15).expect("expected protocol version 15");
    let (schemas, defs) = shorthand_contract();
    let mut added_property = schemas.clone();
    added_property["note"]["properties"]["summary"] =
        json!({ "type": "string", "maxLength": 100, "position": 5 });
    let mut added_type = schemas.clone();
    added_type["tag"] = document_type(json!({ "name": text(0) }));
    // A longer bound is admitted, a shorter one is not
    let mut longer = schemas.clone();
    longer["note"]["properties"]["meta"]["properties"]["lang"]["maxLength"] = json!(9);
    let mut shorter = schemas.clone();
    shorter["note"]["properties"]["meta"]["properties"]["lang"]["maxLength"] = json!(7);
    let mut retyped = schemas.clone();
    retyped["note"]["properties"]["meta"]["properties"]["lang"] =
        json!({ "type": "i64", "position": 0 });
    let mut removed = schemas.clone();
    removed["note"]["properties"]
        .as_object_mut()
        .expect("expected properties")
        .remove("digest");
    let mut changed_def = defs.clone();
    changed_def["tag"]["maxLength"] = json!(15);
    // A contract registered at 15 says `"type": "integer"` and leaves the type to its bounds,
    // which give the type the updates name
    let mut schemas_of_15 = schemas.clone();
    schemas_of_15["note"]["properties"]["count"]["type"] = json!("integer");
    for (registered_at, carried_as_definitions) in
        [(fifteen, false), (latest, false), (latest, true)]
    {
        let registered_schemas = if registered_at.protocol_version == 15 {
            &schemas_of_15
        } else {
            &schemas
        };
        let old = registered(registered_schemas, &defs, 1, registered_at).unwrap_or_else(|error| {
            panic!(
                "expected the contract to register at {}: {error}",
                registered_at.protocol_version
            )
        });
        let old = if carried_as_definitions {
            through_definitions(&old)
                .unwrap_or_else(|error| panic!("expected it through definitions: {error}"))
        } else {
            old
        };
        for (label, new_schemas, new_defs, accepted) in [
            ("unchanged", &schemas, &defs, true),
            ("a property added", &added_property, &defs, true),
            ("a document type added", &added_type, &defs, true),
            ("a maxLength raised", &longer, &defs, true),
            ("a maxLength lowered", &shorter, &defs, false),
            ("a type changed", &retyped, &defs, false),
            ("a property removed", &removed, &defs, false),
            ("a definition changed", &schemas, &changed_def, false),
        ] {
            let label = format!(
                "{label}, registered at {} from {}",
                registered_at.protocol_version,
                if carried_as_definitions {
                    "definitions"
                } else {
                    "schemas"
                }
            );
            let from_schemas = registered(new_schemas, new_defs, 2, latest)
                .unwrap_or_else(|error| panic!("{label}: expected the new contract: {error}"));
            let from_definitions = through_definitions(&from_schemas).unwrap_or_else(|error| {
                panic!("{label}: expected it through definitions: {error}")
            });
            let carrying_schemas = update_errors(&old, &from_schemas);
            let carrying_definitions = update_errors(&old, &from_definitions);
            assert_eq!(carrying_definitions, carrying_schemas, "{label}");
            assert_eq!(
                carrying_definitions.is_empty(),
                accepted,
                "{label}: {carrying_definitions:?}"
            );
        }
    }
}

/// Every contract of the corpus and every system contract, updated to itself at its next
/// version: the update carrying definitions is judged as the one carrying schemas.
#[test]
fn should_judge_every_contract_updated_through_definitions_as_through_schemas() {
    let mut judged = 0;
    let mut differences = Vec::new();
    for (origin, contract) in every_contract() {
        let mut next = contract.clone();
        next.set_version(next.version() + 1);
        let Ok(from_schemas) = DataContract::try_from_platform_versioned(
            with_schemas(&origin, &next),
            true,
            &mut vec![],
            PlatformVersion::latest(),
        ) else {
            continue;
        };
        let from_definitions = match through_definitions(&next) {
            Ok(contract) => contract,
            Err(error) => {
                differences.push(format!("{origin}: not built through definitions: {error}"));
                continue;
            }
        };
        judged += 1;
        let carrying_schemas = update_errors(&contract, &from_schemas);
        let carrying_definitions = update_errors(&contract, &from_definitions);
        if carrying_schemas != carrying_definitions {
            differences.push(format!(
                "{origin}: schemas {carrying_schemas:?}, definitions {carrying_definitions:?}"
            ));
        }
    }
    assert!(
        differences.is_empty(),
        "{} differences over {judged} updates:\n{}",
        differences.len(),
        differences.join("\n")
    );
    assert_eq!(judged, 753, "updates judged");
}

/// The schemas the check_tx depth check reads: the raw schemas and `$defs` of format version 1
/// as the format holds them, and for format version 3 those its definitions write back to, the
/// `$defs` written only where the contract has a document type, as a block writes them.
#[test]
fn should_give_the_depth_check_the_schemas_definitions_write_back_to() {
    let latest = PlatformVersion::latest();
    for (origin, contract) in every_contract() {
        let schemas = with_schemas(&origin, &contract);
        let read = schemas
            .schemas_for_depth_check(latest)
            .expect("expected format version 1 to give its schemas");
        assert!(
            matches!(read.document_schemas, Cow::Borrowed(_)),
            "{origin}: format version 1 lends its own schemas"
        );
        assert_eq!(
            &*read.document_schemas,
            schemas.document_schemas(),
            "{origin}"
        );
        assert_eq!(
            read.schema_defs.as_deref(),
            schemas.schema_defs(),
            "{origin}"
        );

        let definitions = with_definitions(&origin, &contract);
        let expected = written_back(&definitions);
        let read = definitions
            .schemas_for_depth_check(latest)
            .expect("expected the definitions to write back");
        assert_eq!(
            &*read.document_schemas,
            expected.document_schemas(),
            "{origin}"
        );
        if expected.document_schemas().is_empty() {
            assert_eq!(
                read.schema_defs, None,
                "{origin}: no document type, no `$defs`"
            );
        } else {
            assert_eq!(
                read.schema_defs.as_deref(),
                expected.schema_defs(),
                "{origin}"
            );
        }
    }
}

/// A build asks each definition whether it would write as a schema, and writes none. For every
/// document type and every `$defs` of every contract the answer is the one writing gives.
#[test]
fn should_answer_whether_every_definition_writes_as_writing_it_does() {
    let latest = PlatformVersion::latest();
    let (mut document_types, mut with_definitions_of_their_own) = (0, 0);
    for (origin, contract) in every_contract() {
        let DataContractInSerializationFormat::V3(v3) = with_definitions(&origin, &contract) else {
            panic!("{origin}: expected format version 3");
        };
        for (name, definition) in &v3.document_definitions {
            assert_eq!(
                definition
                    .ensure_writes_as_schema(latest)
                    .map_err(|error| error.to_string()),
                definition
                    .to_schema(latest)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
                "{origin}: {name}"
            );
            document_types += 1;
        }
        if let Some(definitions) = &v3.definitions {
            assert_eq!(
                definitions
                    .ensure_write_as_schema_defs(latest)
                    .map_err(|error| error.to_string()),
                definitions
                    .to_schema_defs(latest)
                    .map(|_| ())
                    .map_err(|error| error.to_string()),
                "{origin}"
            );
            with_definitions_of_their_own += 1;
        }
    }
    assert!(document_types > 1_000, "{document_types} document types");
    assert!(
        with_definitions_of_their_own > 10,
        "{with_definitions_of_their_own} contracts with `$defs`"
    );
}

/// A mempool walks a contract of definitions from the definitions, and writes no schema for
/// it: not a document type's, and not the contract's `$defs`, whether the contract has
/// document types or tokens alone.
#[test]
fn should_write_no_schema_for_the_depth_check_of_a_mempool() {
    let latest = PlatformVersion::latest();
    let mut checked = 0;
    for (origin, contract) in every_contract() {
        let format = with_definitions(&origin, &contract);
        let before = schemas_written();
        format
            .first_schema_depth_error_for_mempool(latest)
            .unwrap_or_else(|error| panic!("{origin}: {error}"));
        assert_eq!(schemas_written(), before, "{origin} had a schema written");
        checked += 1;
    }
    assert!(checked > 700, "{checked} contracts");
}

/// A definition whose schema would nest deeper than a schema registers does not write back: the
/// depth check is refused it with the error the parse of a block gives.
#[test]
fn should_refuse_the_depth_check_a_definition_that_does_not_write_back_as_a_block_does() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let latest = PlatformVersion::latest();
            let max_depth = usize::from(
                latest
                    .dpp
                    .contract_versions
                    .document_type_versions
                    .schema
                    .max_depth,
            );
            // Objects nested one level past the deepest a schema registers
            let mut property = json!({ "type": "string", "maxLength": 10, "position": 0 });
            for _ in 0..(max_depth - 1) / 2 {
                property = json!({
                    "type": "object",
                    "properties": { "a": property },
                    "additionalProperties": false,
                    "position": 0
                });
            }
            let schema = json!({
                "type": "object",
                "properties": { "p": property },
                "additionalProperties": false
            });
            let definition: DocumentTypeDefinitionV0 =
                serde_json::from_value(schema).expect("expected a definition of that depth");
            let mut format = definitions_of(
                json!({
                    "note": {
                        "type": "object",
                        "properties": { "m": { "type": "string", "maxLength": 9, "position": 0 } },
                        "additionalProperties": false
                    }
                }),
                None,
            );
            let DataContractInSerializationFormat::V3(v3) = &mut format else {
                panic!("expected format version 3");
            };
            v3.document_definitions
                .insert("item".to_string(), DocumentTypeDefinition::V0(definition));

            let depth_check_error = format
                .schemas_for_depth_check(latest)
                .expect_err("expected the definition not to write back");
            // The mempool is refused it too, and writes no schema to find that
            let before = schemas_written();
            let mempool_error = format
                .first_schema_depth_error_for_mempool(latest)
                .expect_err("expected the mempool to be refused the definition");
            assert_eq!(schemas_written(), before);
            assert_eq!(mempool_error.to_string(), depth_check_error.to_string());
            let block_error =
                DataContract::try_from_platform_versioned(format, true, &mut vec![], latest)
                    .expect_err("expected the parse to refuse the definition");
            assert!(
                matches!(&depth_check_error, ProtocolError::ConsensusError(error)
                    if matches!(**error, ConsensusError::BasicError(_))),
                "{depth_check_error}"
            );
            assert_eq!(depth_check_error.to_string(), block_error.to_string());
            assert!(
                depth_check_error
                    .to_string()
                    .contains("does not write as a schema"),
                "{depth_check_error}"
            );
        })
        .expect("expected the thread to start")
        .join()
        .expect("expected the checks to pass");
}

/// A document type of `count` string properties and one index listing them all.
fn indexed_by(count: u64) -> JsonValue {
    let properties: serde_json::Map<String, JsonValue> = (0..count)
        .map(|position| (format!("p{position}"), text(position)))
        .collect();
    let listed: Vec<JsonValue> = (0..count)
        .map(|position| json!({ format!("p{position}"): "asc" }))
        .collect();
    json!({
        "type": "object",
        "properties": properties,
        "indices": [{ "name": "all", "properties": listed }],
        "additionalProperties": false
    })
}

/// A mempool refuses a contract of definitions whose index lists more properties than an index
/// may before it parses the contract, with the refusal a block gives it, and accepts the most
/// an index may list.
#[test]
fn should_refuse_in_a_mempool_an_index_listing_more_properties_than_a_block_admits() {
    let latest = PlatformVersion::latest();

    let within = definitions_of(json!({ "item": indexed_by(10) }), None);
    assert_eq!(
        within
            .first_schema_depth_error_for_mempool(latest)
            .expect("expected the check to run"),
        None
    );
    DataContract::try_from_platform_versioned(within, true, &mut vec![], latest)
        .expect("expected a block to register an index of ten properties");

    // The document type refused is not the first by name: every document type is checked
    let past = definitions_of(json!({ "a": indexed_by(10), "item": indexed_by(11) }), None);
    let mempool_error = past
        .first_schema_depth_error_for_mempool(latest)
        .expect("expected the check to run")
        .expect("expected the mempool to refuse the index");
    let block_error = DataContract::try_from_platform_versioned(past, true, &mut vec![], latest)
        .expect_err("expected a block to refuse the index");
    assert_eq!(
        ProtocolError::ConsensusError(Box::new(mempool_error)).to_string(),
        block_error.to_string()
    );
    assert!(
        block_error
            .to_string()
            .contains("11 entries are not 1 to 10"),
        "{block_error}"
    );
    assert!(
        block_error.to_string().contains("indices.0.properties"),
        "{block_error}"
    );
}

/// The mempool's refusal of an index does not depend on how many properties past the limit it
/// lists: an index of thousands is refused as one of eleven is, without the contract being
/// built.
#[test]
fn should_refuse_in_a_mempool_an_index_of_thousands_of_properties_without_building_it() {
    let latest = PlatformVersion::latest();
    let mut format = definitions_of(json!({ "item": indexed_by(11) }), None);
    let DataContractInSerializationFormat::V3(v3) = &mut format else {
        panic!("expected format version 3");
    };
    let DocumentTypeDefinition::V0(definition) = v3
        .document_definitions
        .get_mut("item")
        .expect("expected the document type");
    let index = definition
        .indices
        .as_mut()
        .and_then(|indices| indices.first_mut())
        .expect("expected the index");
    let properties = index.properties.as_mut().expect("expected its properties");
    let listed = properties.first().expect("expected a property").clone();
    properties.resize(4000, listed);

    let error = format
        .first_schema_depth_error_for_mempool(latest)
        .expect("expected the check to run")
        .expect("expected the mempool to refuse the index");
    assert!(
        error.to_string().contains("4000 entries are not 1 to 10"),
        "{error}"
    );
}
