//! Generation 3 of document validation (protocol version 16): the values of a document type an
//! elected moderation team can clear take up to `max_elected_moderated_field_value_size`
//! bytes, and those of every other type `max_field_value_size`, against generation 2 at
//! protocol version 15, which holds every type to `max_field_value_size`.

use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::config::moderation::{
    ContractModerationConfig, ContractModerators, ElectedModerators, InterimModerators,
    ModerationAbility, DEFAULT_ELECTION_WINDOW_SECONDS,
};
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::methods::validate_document::DataContractDocumentValidationMethodsV0;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::DataContract;
use crate::tests::fixtures::get_data_contract_fixture;
use platform_value::{platform_value, Identifier, Value};
use platform_version::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// The cap of a document type an elected team can clear, at the latest protocol version.
const ELECTED_CAP: usize = 64_000;
/// The cap of every other document type.
const DEFAULT_CAP: usize = 5_120;

/// A contract whose `post` type holds a `body` string and a `blob` byte array, neither of
/// them bounded by the schema, and whose moderation is `moderators` when given.
fn post_contract(moderators: Option<ContractModerators>) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    contract
        .set_document_schema(
            "post",
            platform_value!({
                "type": "object",
                "properties": {
                    "body": { "type": "string", "position": 0 },
                    "blob": { "type": "array", "byteArray": true, "position": 1 },
                },
                "additionalProperties": false,
            }),
            true,
            &mut Vec::new(),
            platform_version,
        )
        .expect("expected the document type to register");
    if let Some(moderators) = moderators {
        contract.set_config(contract.config().clone().with_moderation(Some(
            ContractModerationConfig {
                banlist: false,
                suspensions: false,
                moderators,
                warnings: false,
            },
        )));
    }
    contract
}

/// An elected declaration moderating `post` with `abilities`, moderated by `interim` until a
/// team is seated.
fn elected(interim: InterimModerators, abilities: &[ModerationAbility]) -> ContractModerators {
    ContractModerators::Elected(Box::new(ElectedModerators {
        join_window: DEFAULT_ELECTION_WINDOW_SECONDS,
        vote_window: DEFAULT_ELECTION_WINDOW_SECONDS,
        challenge_cool_down: None,
        election_delay: None,
        max_added_moderators: 0,
        moderated_document_types: BTreeMap::from([(
            "post".to_string(),
            abilities.iter().copied().collect(),
        )]),
        interim,
        owner_protected: false,
    }))
}

/// A contract whose elected team deletes `post` documents, moderated by its owner until a team
/// is seated.
fn qualifying_contract() -> DataContract {
    post_contract(Some(elected(
        InterimModerators::ContractOwner,
        &[ModerationAbility::DeleteDocuments],
    )))
}

/// Document validation's verdict on a `post` whose `property` holds `size` bytes.
fn errors_with_a_value_of(
    contract: &DataContract,
    property: &str,
    size: usize,
    platform_version: &PlatformVersion,
) -> Vec<ConsensusError> {
    let value = match property {
        "body" => Value::Text("x".repeat(size)),
        _ => Value::Bytes(vec![7; size]),
    };
    contract
        .validate_document_properties(
            "post",
            Value::Map(vec![(Value::Text(property.to_string()), value)]),
            &DocumentSystemValues::default(),
            platform_version,
        )
        .expect("expected document validation to run")
        .errors
}

/// The cap the size error names, or `None` when the document is valid.
fn refused_over(errors: &[ConsensusError]) -> Option<u64> {
    match errors {
        [] => None,
        [ConsensusError::BasicError(BasicError::DocumentFieldMaxSizeExceededError(error))] => {
            Some(error.max_size_bytes())
        }
        other => panic!("expected the size error or none, got {other:?}"),
    }
}

/// On a document type an elected team deletes, moderated by its owner until a team is seated,
/// a string or a byte array takes up to 64,000 bytes at protocol version 16; a byte more is
/// refused with the size error naming that cap.
#[test]
fn should_hold_a_value_of_a_type_an_elected_team_deletes_to_64000_bytes() {
    let latest = PlatformVersion::latest();
    assert_eq!(
        latest.system_limits.max_elected_moderated_field_value_size,
        Some(ELECTED_CAP as u32)
    );
    let contract = qualifying_contract();
    for property in ["body", "blob"] {
        assert_eq!(
            refused_over(&errors_with_a_value_of(
                &contract,
                property,
                ELECTED_CAP,
                latest
            )),
            None,
            "{property}"
        );
        assert_eq!(
            refused_over(&errors_with_a_value_of(
                &contract,
                property,
                ELECTED_CAP + 1,
                latest
            )),
            Some(ELECTED_CAP as u64),
            "{property}"
        );
    }
}

/// A value nested in an array of a qualifying type is held to the same cap: the cap is on each
/// value, at any depth.
#[test]
fn should_hold_a_nested_value_of_a_qualifying_type_to_the_same_cap() {
    let latest = PlatformVersion::latest();
    let mut contract = qualifying_contract();
    contract
        .set_document_schema(
            "post",
            platform_value!({
                "type": "object",
                "properties": {
                    "parts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": 2,
                        "position": 0,
                    },
                },
                "additionalProperties": false,
            }),
            true,
            &mut Vec::new(),
            latest,
        )
        .expect("expected the document type to register");
    let parts = |size: usize| {
        Value::Map(vec![(
            Value::Text("parts".to_string()),
            Value::Array(vec![
                Value::Text("a".to_string()),
                Value::Text("x".repeat(size)),
            ]),
        )])
    };
    let errors = |size| {
        contract
            .validate_document_properties(
                "post",
                parts(size),
                &DocumentSystemValues::default(),
                latest,
            )
            .expect("expected document validation to run")
            .errors
    };
    assert_eq!(refused_over(&errors(ELECTED_CAP)), None);
    assert_eq!(
        refused_over(&errors(ELECTED_CAP + 1)),
        Some(ELECTED_CAP as u64)
    );
}

/// The interims under which somebody moderates the type whenever it can be used qualify: the
/// owner, appointed moderators, and nobody with the type blocked until a team is seated. The
/// interim that leaves the type used and unmoderated until then does not.
#[test]
fn should_lift_the_cap_only_when_somebody_moderates_the_type_whenever_it_can_be_used() {
    let latest = PlatformVersion::latest();
    let cases = [
        (InterimModerators::ContractOwner, Some(ELECTED_CAP)),
        (
            InterimModerators::AppointedModerators(BTreeSet::from([Identifier::new([9; 32])])),
            Some(ELECTED_CAP),
        ),
        (InterimModerators::NotYetUsable, Some(ELECTED_CAP)),
        (InterimModerators::NoModeration, None),
    ];
    for (interim, cap) in cases {
        let label = format!("{interim:?}");
        let contract = post_contract(Some(elected(
            interim,
            &[ModerationAbility::DeleteDocuments],
        )));
        let cap = cap.unwrap_or(DEFAULT_CAP);
        assert_eq!(
            refused_over(&errors_with_a_value_of(&contract, "body", cap, latest)),
            None,
            "{label}"
        );
        assert_eq!(
            refused_over(&errors_with_a_value_of(&contract, "body", cap + 1, latest)),
            Some(cap as u64),
            "{label}"
        );
    }
}

/// A type the elected team moderates without deleting its documents keeps the 5,120 byte cap,
/// whatever else the team may do on it.
#[test]
fn should_keep_the_cap_of_a_type_the_elected_team_cannot_delete() {
    let latest = PlatformVersion::latest();
    let contract = post_contract(Some(elected(
        InterimModerators::ContractOwner,
        &[
            ModerationAbility::Ban,
            ModerationAbility::Suspend,
            ModerationAbility::Warn,
            ModerationAbility::ChangeDocumentFields,
        ],
    )));
    assert_eq!(
        refused_over(&errors_with_a_value_of(
            &contract,
            "body",
            DEFAULT_CAP + 1,
            latest
        )),
        Some(DEFAULT_CAP as u64)
    );
}

/// A type the elected declaration does not moderate keeps the 5,120 byte cap, beside one it
/// does on the same contract.
#[test]
fn should_keep_the_cap_of_a_type_the_elected_team_does_not_moderate() {
    let latest = PlatformVersion::latest();
    let mut contract = qualifying_contract();
    contract
        .set_document_schema(
            "note",
            platform_value!({
                "type": "object",
                "properties": { "body": { "type": "string", "position": 0 } },
                "additionalProperties": false,
            }),
            true,
            &mut Vec::new(),
            latest,
        )
        .expect("expected the document type to register");
    let errors = contract
        .validate_document_properties(
            "note",
            Value::Map(vec![(
                Value::Text("body".to_string()),
                Value::Text("x".repeat(DEFAULT_CAP + 1)),
            )]),
            &DocumentSystemValues::default(),
            latest,
        )
        .expect("expected document validation to run")
        .errors;
    assert_eq!(refused_over(&errors), Some(DEFAULT_CAP as u64));
}

/// Moderation by the owner or by appointed moderators, and no moderation, keep the 5,120 byte
/// cap: only an elected team lifts it.
#[test]
fn should_keep_the_cap_without_an_elected_team() {
    let latest = PlatformVersion::latest();
    for moderators in [
        None,
        Some(ContractModerators::ContractOwner),
        Some(ContractModerators::AppointedModerators(BTreeSet::from([
            Identifier::new([9; 32]),
        ]))),
    ] {
        let label = format!("{moderators:?}");
        let contract = post_contract(moderators);
        assert_eq!(
            refused_over(&errors_with_a_value_of(
                &contract,
                "body",
                DEFAULT_CAP,
                latest
            )),
            None,
            "{label}"
        );
        assert_eq!(
            refused_over(&errors_with_a_value_of(
                &contract,
                "body",
                DEFAULT_CAP + 1,
                latest
            )),
            Some(DEFAULT_CAP as u64),
            "{label}"
        );
    }
}

/// Protocol version 15 selects generation 2, which holds every type to 5,120 bytes, a type an
/// elected team deletes too, as before generation 2 was handed its cap. Protocol version 14
/// selects generation 1, the same.
#[test]
fn should_keep_the_cap_of_a_qualifying_type_before_protocol_version_16() {
    let contract = qualifying_contract();
    for protocol_version in [14, 15] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the protocol version");
        assert_eq!(
            platform_version
                .system_limits
                .max_elected_moderated_field_value_size,
            None
        );
        assert_eq!(
            refused_over(&errors_with_a_value_of(
                &contract,
                "body",
                DEFAULT_CAP,
                platform_version
            )),
            None,
            "protocol version {protocol_version}"
        );
        assert_eq!(
            refused_over(&errors_with_a_value_of(
                &contract,
                "body",
                DEFAULT_CAP + 1,
                platform_version
            )),
            Some(DEFAULT_CAP as u64),
            "protocol version {protocol_version}"
        );
    }
}

/// The whole document goes through the same cap as its properties: `validate_document`, which
/// a create and a replace run, admits 64,000 bytes on a qualifying type.
#[test]
fn should_hold_a_whole_document_of_a_qualifying_type_to_the_same_cap() {
    use crate::document::{Document, DocumentV0};
    let latest = PlatformVersion::latest();
    let contract = qualifying_contract();
    let document = |size: usize| -> Document {
        DocumentV0 {
            id: Identifier::new([1; 32]),
            owner_id: contract.owner_id(),
            properties: BTreeMap::from([("body".to_string(), Value::Text("x".repeat(size)))]),
            ..Default::default()
        }
        .into()
    };
    let errors = |size| {
        contract
            .validate_document("post", &document(size), latest)
            .expect("expected document validation to run")
            .errors
    };
    assert_eq!(refused_over(&errors(ELECTED_CAP)), None);
    assert_eq!(
        refused_over(&errors(ELECTED_CAP + 1)),
        Some(ELECTED_CAP as u64)
    );
}
