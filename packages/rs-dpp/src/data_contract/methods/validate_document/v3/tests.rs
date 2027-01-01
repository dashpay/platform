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
use crate::data_contract::document_type::property_constraints::{
    DocumentSystemValues, StoredVersion,
};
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
/// them bounded by the schema, and whose moderation is `moderators` when given, the type then
/// letting its moderators delete its documents (`moderatorAbilities.delete`), as a type an
/// elected team deletes from must.
fn post_contract(moderators: Option<ContractModerators>) -> DataContract {
    let abilities = moderators
        .is_some()
        .then(|| platform_value!({ "delete": true }));
    post_contract_with(abilities, moderators)
}

/// A contract whose `post` type holds a `body` string, a `blob` byte array, a `tag` string and
/// a `meta` object holding a `note` string, none of them bounded by the schema, gives its
/// moderators `abilities` when given (`moderatorAbilities`), and whose moderation is
/// `moderators` when given.
fn post_contract_with(
    abilities: Option<Value>,
    moderators: Option<ContractModerators>,
) -> DataContract {
    post_contract_with_documents(abilities, moderators, true)
}

/// The same, its documents mutable or not (`documentsMutable`).
fn post_contract_with_documents(
    abilities: Option<Value>,
    moderators: Option<ContractModerators>,
    documents_mutable: bool,
) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    // Before the type: a type moderators act on needs the declaration.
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
    let mut schema = platform_value!({
        "type": "object",
        "properties": {
            "body": { "type": "string", "position": 0 },
            "blob": { "type": "array", "byteArray": true, "position": 1 },
            "tag": { "type": "string", "position": 2 },
            "meta": {
                "type": "object",
                "properties": { "note": { "type": "string", "position": 0 } },
                "additionalProperties": false,
                "position": 3,
            },
        },
        "additionalProperties": false,
    });
    if let Some(abilities) = abilities {
        schema
            .set_value("moderatorAbilities", abilities)
            .expect("expected to set the moderator abilities");
    }
    if !documents_mutable {
        schema
            .set_value("documentsMutable", Value::Bool(false))
            .expect("expected to make the documents immutable");
        schema
            .set_value(
                "required",
                Value::Array(vec![Value::Text("$createdAt".to_string())]),
            )
            .expect("expected to require the creation time");
    }
    contract
        .set_document_schema("post", schema, true, &mut Vec::new(), platform_version)
        .expect("expected the document type to register");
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

/// The same declaration, protecting the contract owner from the team or not.
fn elected_protecting_owner(owner_protected: bool) -> ContractModerators {
    let ContractModerators::Elected(mut declaration) = elected(
        InterimModerators::ContractOwner,
        &[ModerationAbility::DeleteDocuments],
    ) else {
        unreachable!("elected gives an elected declaration")
    };
    declaration.owner_protected = owner_protected;
    ContractModerators::Elected(declaration)
}

/// Document validation's verdict on a `post` holding `properties`, at the latest version.
fn errors_with(contract: &DataContract, properties: Vec<(&str, Value)>) -> Vec<ConsensusError> {
    contract
        .validate_document_properties(
            "post",
            Value::Map(
                properties
                    .into_iter()
                    .map(|(name, value)| (Value::Text(name.to_string()), value))
                    .collect(),
            ),
            &DocumentSystemValues::default(),
            PlatformVersion::latest(),
        )
        .expect("expected document validation to run")
        .errors
}

/// The field and the cap the size error names, or `None` when the document is valid.
fn refused_field(errors: &[ConsensusError]) -> Option<(String, u64)> {
    match errors {
        [] => None,
        [ConsensusError::BasicError(BasicError::DocumentFieldMaxSizeExceededError(error))] => {
            Some((error.field().to_string(), error.max_size_bytes()))
        }
        other => panic!("expected the size error or none, got {other:?}"),
    }
}

/// A declaration protecting the contract owner from the team keeps the 5,120 byte cap: the
/// owner's documents would be beyond the team's reach, and an owner can take over a document
/// by a transfer. The same declaration without the protection lifts it.
#[test]
fn should_keep_the_cap_when_the_owner_is_protected_from_the_team() {
    let latest = PlatformVersion::latest();
    let deletable = || Some(platform_value!({ "delete": true }));
    let protected = post_contract_with(deletable(), Some(elected_protecting_owner(true)));
    assert_eq!(
        refused_over(&errors_with_a_value_of(
            &protected,
            "body",
            DEFAULT_CAP + 1,
            latest
        )),
        Some(DEFAULT_CAP as u64)
    );
    let unprotected = post_contract_with(deletable(), Some(elected_protecting_owner(false)));
    assert_eq!(
        refused_over(&errors_with_a_value_of(
            &unprotected,
            "body",
            ELECTED_CAP,
            latest
        )),
        None
    );
}

/// A type whose moderators may delete a document only within a window after its last change
/// (`deleteWithin`) keeps the 5,120 byte cap: past the window only a settled deletion removes
/// a document, which the interim cannot make. The same type without a window lifts it.
#[test]
fn should_keep_the_cap_of_a_type_with_a_deletion_window() {
    let moderators = || {
        Some(elected(
            InterimModerators::ContractOwner,
            &[ModerationAbility::DeleteDocuments],
        ))
    };
    let body = |size: usize| vec![("body", Value::Text("x".repeat(size)))];
    // A window is measured from the last change, so a type whose documents can be replaced
    // has to keep `$updatedAt`; these are immutable instead.
    let windowed = post_contract_with_documents(
        Some(platform_value!({ "delete": true, "deleteWithin": 86_400 })),
        moderators(),
        false,
    );
    assert_eq!(
        refused_field(&errors_with(&windowed, body(DEFAULT_CAP + 1))),
        Some(("body".to_string(), DEFAULT_CAP as u64))
    );
    let unwindowed = post_contract_with(Some(platform_value!({ "delete": true })), moderators());
    assert_eq!(
        refused_field(&errors_with(&unwindowed, body(ELECTED_CAP))),
        None
    );
}

/// The fields a moderator's deletion keeps in its public removal record
/// (`deleteKeepsFields`) stay at 5,120 bytes on a type whose other values take 64,000: a
/// kept string, and a string inside a kept object, of 5,121 bytes are refused naming the kept
/// path and 5,120, beside a body of 64,000 bytes, which alone passes.
#[test]
fn should_hold_the_fields_a_deletion_keeps_to_the_ordinary_cap() {
    let contract = post_contract_with(
        Some(platform_value!({ "delete": true, "deleteKeepsFields": ["tag", "meta"] })),
        Some(elected(
            InterimModerators::ContractOwner,
            &[ModerationAbility::DeleteDocuments],
        )),
    );
    let body = || ("body", Value::Text("x".repeat(ELECTED_CAP)));
    assert_eq!(refused_field(&errors_with(&contract, vec![body()])), None);
    assert_eq!(
        refused_field(&errors_with(
            &contract,
            vec![body(), ("tag", Value::Text("t".repeat(DEFAULT_CAP)))]
        )),
        None
    );
    assert_eq!(
        refused_field(&errors_with(
            &contract,
            vec![body(), ("tag", Value::Text("t".repeat(DEFAULT_CAP + 1)))]
        )),
        Some(("tag".to_string(), DEFAULT_CAP as u64))
    );
    let meta = Value::Map(vec![(
        Value::Text("note".to_string()),
        Value::Text("n".repeat(DEFAULT_CAP + 1)),
    )]);
    assert_eq!(
        refused_field(&errors_with(&contract, vec![body(), ("meta", meta)])),
        Some(("meta".to_string(), DEFAULT_CAP as u64))
    );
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

/// A byte array of `size` bytes as the list of bytes it may also arrive as.
fn byte_list(size: usize) -> Value {
    Value::Array(vec![Value::U8(7); size])
}

/// Document validation's verdict on a `post` holding `properties`, at `platform_version`.
fn errors_at(
    contract: &DataContract,
    properties: Vec<(&str, Value)>,
    platform_version: &PlatformVersion,
) -> Vec<ConsensusError> {
    contract
        .validate_document_properties(
            "post",
            Value::Map(
                properties
                    .into_iter()
                    .map(|(name, value)| (Value::Text(name.to_string()), value))
                    .collect(),
            ),
            &DocumentSystemValues::default(),
            platform_version,
        )
        .expect("expected document validation to run")
        .errors
}

/// A byte array is held to the cap of its document type whether it arrives as bytes or as a
/// list of bytes, both of which the document serializer stores as the same binary field: at
/// the cap both pass, a byte more and both are refused naming the property and the cap. A
/// type without an elected team that deletes its documents refuses a 64,000 byte array in
/// either form.
#[test]
fn should_hold_a_byte_array_to_the_cap_in_either_form() {
    let ordinary = post_contract(None);
    let qualifying = qualifying_contract();
    let cases = [
        (&ordinary, DEFAULT_CAP, DEFAULT_CAP),
        (&ordinary, ELECTED_CAP, DEFAULT_CAP),
        (&qualifying, ELECTED_CAP, ELECTED_CAP),
    ];
    for (contract, size, cap) in cases {
        for (form, blob) in [
            ("bytes", Value::Bytes(vec![7; size])),
            ("a list of bytes", byte_list(size)),
        ] {
            assert_eq!(
                refused_field(&errors_with(contract, vec![("blob", blob)])),
                (size > cap).then(|| ("blob".to_string(), cap as u64)),
                "{size} bytes as {form} under a cap of {cap}"
            );
        }
        for (form, blob) in [
            ("bytes", Value::Bytes(vec![7; cap + 1])),
            ("a list of bytes", byte_list(cap + 1)),
        ] {
            assert_eq!(
                refused_field(&errors_with(contract, vec![("blob", blob)])),
                Some(("blob".to_string(), cap as u64)),
                "{} bytes as {form} under a cap of {cap}",
                cap + 1
            );
        }
    }
}

/// A byte array a moderator's deletion keeps (`deleteKeepsFields`) is held to the ordinary
/// cap in either form, on a type whose other values take 64,000 bytes.
#[test]
fn should_hold_a_kept_byte_array_to_the_ordinary_cap_in_either_form() {
    let contract = post_contract_with(
        Some(platform_value!({ "delete": true, "deleteKeepsFields": ["blob"] })),
        Some(elected(
            InterimModerators::ContractOwner,
            &[ModerationAbility::DeleteDocuments],
        )),
    );
    let body = || ("body", Value::Text("x".repeat(ELECTED_CAP)));
    for (form, blob) in [
        ("bytes", Value::Bytes(vec![7; DEFAULT_CAP])),
        ("a list of bytes", byte_list(DEFAULT_CAP)),
    ] {
        assert_eq!(
            refused_field(&errors_with(&contract, vec![body(), ("blob", blob)])),
            None,
            "{form}"
        );
    }
    for (form, blob) in [
        ("bytes", Value::Bytes(vec![7; DEFAULT_CAP + 1])),
        ("a list of bytes", byte_list(DEFAULT_CAP + 1)),
    ] {
        assert_eq!(
            refused_field(&errors_with(&contract, vec![body(), ("blob", blob)])),
            Some(("blob".to_string(), DEFAULT_CAP as u64)),
            "{form}"
        );
    }
}

/// A byte array inside an object, and each byte array of a typed array of them, is measured
/// as one value in either form too, the refusal naming the top-level property holding it.
#[test]
fn should_hold_a_nested_byte_array_to_the_cap_in_either_form() {
    let latest = PlatformVersion::latest();
    let mut contract = post_contract(None);
    contract
        .set_document_schema(
            "post",
            platform_value!({
                "type": "object",
                "properties": {
                    "meta": {
                        "type": "object",
                        "properties": {
                            "data": { "type": "array", "byteArray": true, "position": 0 },
                        },
                        "additionalProperties": false,
                        "position": 0,
                    },
                    "parts": {
                        "type": "array",
                        "items": { "type": "array", "byteArray": true },
                        "maxItems": 2,
                        "position": 1,
                    },
                },
                "additionalProperties": false,
            }),
            true,
            &mut Vec::new(),
            latest,
        )
        .expect("expected the document type to register");
    let meta = |data: Value| {
        (
            "meta",
            Value::Map(vec![(Value::Text("data".to_string()), data)]),
        )
    };
    let parts = |part: Value| ("parts", Value::Array(vec![Value::Bytes(vec![1]), part]));
    for size in [DEFAULT_CAP, DEFAULT_CAP + 1] {
        let refused =
            |name: &str| (size > DEFAULT_CAP).then(|| (name.to_string(), DEFAULT_CAP as u64));
        for (form, data) in [
            ("bytes", Value::Bytes(vec![7; size])),
            ("a list of bytes", byte_list(size)),
        ] {
            assert_eq!(
                refused_field(&errors_with(&contract, vec![meta(data.clone())])),
                refused("meta"),
                "{size} bytes as {form} in an object"
            );
            assert_eq!(
                refused_field(&errors_with(&contract, vec![parts(data)])),
                refused("parts"),
                "{size} bytes as {form} in a typed array"
            );
        }
    }
}

/// Only a declared byte array is measured as one value: a list holding a member that is not a
/// byte is not read as bytes and is measured element by element, as are a list the type does
/// not declare, a list in a string member, and a declared typed array of strings, exactly as
/// `Value::has_data_larger_than` measures them.
#[test]
fn should_measure_every_other_list_element_by_element() {
    use super::value_sizes::{first_value_larger_than, Declared};
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;

    let latest = PlatformVersion::latest();
    let mut contract = post_contract(None);
    contract
        .set_document_schema(
            "post",
            platform_value!({
                "type": "object",
                "properties": {
                    "body": { "type": "string", "position": 0 },
                    "blob": { "type": "array", "byteArray": true, "position": 1 },
                    "meta": {
                        "type": "object",
                        "properties": { "note": { "type": "string", "position": 0 } },
                        "additionalProperties": false,
                        "position": 2,
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": 2,
                        "position": 3,
                    },
                },
                "additionalProperties": false,
            }),
            true,
            &mut Vec::new(),
            latest,
        )
        .expect("expected the document type to register");
    let document_type = contract
        .document_type_for_name("post")
        .expect("expected the post type");
    let declared = Declared::Object(document_type.properties());
    let size = DEFAULT_CAP as u32;
    let mut mixed = vec![Value::U8(7); DEFAULT_CAP + 1];
    mixed.push(Value::U64(7));
    let tags = || {
        Value::Array(vec![
            Value::Text("t".to_string()),
            Value::Text("t".repeat(DEFAULT_CAP + 1)),
        ])
    };
    let properties =
        |name: &str, value: Value| Value::Map(vec![(Value::Text(name.to_string()), value)]);
    let cases = [
        properties("blob", Value::Array(mixed)),
        properties("undeclared", byte_list(DEFAULT_CAP + 1)),
        properties(
            "meta",
            Value::Map(vec![(
                Value::Text("note".to_string()),
                byte_list(DEFAULT_CAP + 1),
            )]),
        ),
        properties("tags", tags()),
        properties("body", Value::Text("x".repeat(DEFAULT_CAP + 1))),
        properties("blob", Value::Bytes(vec![7; DEFAULT_CAP + 1])),
    ];
    for value in cases {
        assert_eq!(
            first_value_larger_than(&value, declared, size),
            value.has_data_larger_than(size),
            "{value:?}"
        );
    }
    // The declared byte array as a list of bytes is the one value measured otherwise
    let blob = properties("blob", byte_list(DEFAULT_CAP + 1));
    assert_eq!(blob.has_data_larger_than(size), None);
    assert_eq!(
        first_value_larger_than(&blob, declared, size),
        Some((
            Some(&Value::Text("blob".to_string())),
            (DEFAULT_CAP + 1) as u32
        ))
    );
    // Through document validation, an oversized string of the typed array is refused naming
    // the array
    assert_eq!(
        refused_field(&errors_with(&contract, vec![("tags", tags())])),
        Some(("tags".to_string(), DEFAULT_CAP as u64))
    );
}

/// Protocol versions 14 and 15 select generations 1 and 2, which measure a list one element
/// at a time: a byte array of a byte more than the cap is refused as bytes and accepted as a
/// list of bytes, as before generation 3.
#[test]
fn should_keep_measuring_a_list_of_bytes_element_by_element_before_protocol_version_16() {
    let contract = post_contract(None);
    for protocol_version in [14, 15] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the protocol version");
        assert_eq!(
            refused_field(&errors_at(
                &contract,
                vec![("blob", Value::Bytes(vec![7; DEFAULT_CAP + 1]))],
                platform_version
            )),
            Some(("blob".to_string(), DEFAULT_CAP as u64)),
            "protocol version {protocol_version}"
        );
        assert_eq!(
            refused_field(&errors_at(
                &contract,
                vec![("blob", byte_list(DEFAULT_CAP + 1))],
                platform_version
            )),
            None,
            "protocol version {protocol_version}"
        );
    }
}

/// A contract whose `ruled` type holds a list of at most four labels, and a rule that
/// looks among the labels of the version a write replaces.
fn ruled_contract() -> DataContract {
    let platform_version = PlatformVersion::latest();
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    contract
        .set_document_schema(
            "ruled",
            platform_value!({
                "type": "object",
                "documentsMutable": true,
                "properties": {
                    "labels": {
                        "type": "array",
                        "maxItems": 4,
                        "items": { "type": "string", "maxLength": 10 },
                        "position": 0
                    }
                },
                "propertyConstraints": {
                    "wasNotClosed": { "not": { "contains": ["$old.labels", { "const": "closed" }] } }
                },
                "additionalProperties": false
            }),
            true,
            &mut Vec::new(),
            platform_version,
        )
        .expect("expected the document type to register");
    contract
}

/// The rules of a document type are judged only once the schema check has passed: a
/// document the schema refuses is refused by it, its rules not judged. Shown with a rule
/// that has no verdict, reading a stored version consensus was not given: a document the
/// schema accepts meets the fault, one it refuses is refused, where the sequence through
/// JSON, which judges the rules first, meets the fault on both.
#[test]
fn should_judge_no_rule_of_a_document_the_schema_refuses() {
    let platform_version = PlatformVersion::latest();
    let contract = ruled_contract();
    let labels = |count: usize| {
        Value::Map(vec![(
            Value::Text("labels".to_string()),
            Value::Array(
                (0..count)
                    .map(|label| Value::Text(format!("label{label}")))
                    .collect(),
            ),
        )])
    };
    // Consensus judging a write without the stored version its rule reads
    let system = DocumentSystemValues {
        consensus: true,
        stored: None,
        ..DocumentSystemValues::owned_by(Identifier::new([1; 32]))
    };

    let accepted_by_the_schema = labels(4);
    assert!(contract
        .validate_document_properties(
            "ruled",
            accepted_by_the_schema.clone(),
            &system,
            platform_version
        )
        .is_err());
    assert!(contract
        .validate_document_properties_v3_through_json(
            "ruled",
            accepted_by_the_schema,
            &system,
            platform_version
        )
        .is_err());

    for refused_by_the_schema in [
        // More labels than `maxItems`
        labels(5),
        // A label that is no string
        Value::Map(vec![(
            Value::Text("labels".to_string()),
            Value::Array(vec![Value::Identifier([7; 32])]),
        )]),
    ] {
        let result = contract
            .validate_document_properties(
                "ruled",
                refused_by_the_schema.clone(),
                &system,
                platform_version,
            )
            .expect("the schema refuses the document before any rule is judged");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::JsonSchemaError(_))]
            ),
            "{:?}",
            result.errors
        );
        assert!(contract
            .validate_document_properties_v3_through_json(
                "ruled",
                refused_by_the_schema,
                &system,
                platform_version
            )
            .is_err());
    }

    // With the stored version given, both give every document the same result
    let system = DocumentSystemValues {
        stored: Some(StoredVersion::Absent),
        ..system
    };
    for properties in [labels(4), labels(5)] {
        assert_eq!(
            format!(
                "{:?}",
                contract.validate_document_properties(
                    "ruled",
                    properties.clone(),
                    &system,
                    platform_version
                )
            ),
            format!(
                "{:?}",
                contract.validate_document_properties_v3_through_json(
                    "ruled",
                    properties,
                    &system,
                    platform_version
                )
            )
        );
    }
}
