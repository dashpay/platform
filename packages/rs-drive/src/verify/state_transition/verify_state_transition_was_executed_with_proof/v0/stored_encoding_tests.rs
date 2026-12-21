//! A create or a replace is verified by comparing the document it describes with the proved
//! one. Generation 2 (protocol version 16) compares each declared property as the document
//! type stores it, so a value the transition carries in another form of the same stored bytes
//! (an integer for a `number` property) matches, and two values the document stores apart (a
//! negative and a positive zero) do not. Generations 0 and 1 compare by value, as they shipped.

use super::*;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::document::DocumentV0;
use dpp::identity::Identity;
use dpp::platform_value;
use dpp::platform_value::platform_value;
use dpp::platform_value::string_encoding::Encoding;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_create_transition::{
    DocumentCreateTransition, DocumentCreateTransitionV0,
};
use dpp::state_transition::batch_transition::document_replace_transition::{
    DocumentReplaceTransition, DocumentReplaceTransitionV0,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
use serde_json::json;
use std::sync::Arc;

const DOCUMENT: [u8; 32] = [0x71; 32];

/// A drive holding a contract with a `reading` type whose `value` is a `number`, and the
/// identity that owns the readings.
struct Fixture {
    drive: Drive,
    contract: DataContract,
    owner: Identity,
}

/// The reading contract at `version`, its `reading` type declared by `reading`.
fn reading_contract(version: u32, reading: serde_json::Value) -> DataContract {
    let contract = json!({
        "$formatVersion": "1",
        "id": Identifier::from([0x72; 32]).to_string(Encoding::Base58),
        "ownerId": Identifier::from([0x73; 32]).to_string(Encoding::Base58),
        "version": version,
        "config": { "$formatVersion": "1" },
        "documentSchemas": { "reading": reading }
    });
    DataContract::from_value(
        platform_value::to_value(contract).expect("the contract converts"),
        true,
        PlatformVersion::latest(),
    )
    .expect("the contract registers")
}

fn fixture() -> Fixture {
    fixture_with(reading_contract(
        1,
        json!({
            "type": "object",
            "documentsMutable": true,
            "properties": { "value": { "type": "number", "position": 0 } },
            "required": ["value"],
            "additionalProperties": false
        }),
    ))
}

/// A drive holding `contract` and the identity that owns the readings.
fn fixture_with(contract: DataContract) -> Fixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    drive
        .insert_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the contract");
    let owner =
        Identity::random_identity(2, Some(81), platform_version).expect("a random identity");
    drive
        .add_new_identity(
            owner.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to add the identity");
    Fixture {
        drive,
        contract,
        owner,
    }
}

impl Fixture {
    fn base(&self) -> DocumentBaseTransition {
        DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::from(DOCUMENT),
            identity_contract_nonce: 1,
            document_type_name: "reading".to_string(),
            data_contract_id: self.contract.id(),
        })
    }

    fn batch(&self, transition: DocumentTransition) -> StateTransition {
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: self.owner.id(),
            transitions: vec![transition],
            ..Default::default()
        }))
    }

    /// A create of the reading carrying `value`.
    fn create(&self, value: Value) -> (StateTransition, DocumentCreateTransition) {
        self.create_with(BTreeMap::from([("value".to_string(), value)]))
    }

    /// A create of the reading carrying `data`.
    fn create_with(
        &self,
        data: BTreeMap<String, Value>,
    ) -> (StateTransition, DocumentCreateTransition) {
        let create = DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
            base: self.base(),
            entropy: [0x74; 32],
            data,
            prefunded_voting_balance: None,
        });
        (
            self.batch(DocumentTransition::Create(create.clone())),
            create,
        )
    }

    /// A replace of the reading, to revision 2, carrying `value`.
    fn replace(&self, value: Value) -> StateTransition {
        self.batch(DocumentTransition::Replace(DocumentReplaceTransition::V0(
            DocumentReplaceTransitionV0 {
                base: self.base(),
                revision: 2,
                data: BTreeMap::from([("value".to_string(), value)]),
            },
        )))
    }

    /// Stores `document` as Drive writes it: serialized by its type, so `value` is written as
    /// the float the type stores.
    fn store(&self, document: &Document) {
        self.store_at(document, PlatformVersion::latest())
    }

    /// Stores `document` as Drive writes it at `platform_version`.
    fn store_at(&self, document: &Document, platform_version: &PlatformVersion) {
        self.drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentRefInfo((document, None)),
                        owner_id: None,
                    },
                    contract: &self.contract,
                    document_type: self
                        .contract
                        .document_type_for_name("reading")
                        .expect("the reading type"),
                },
                false,
                BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert the reading");
    }

    /// Stores the document `create` writes.
    fn store_created(&self, create: &DocumentCreateTransition) {
        let platform_version = PlatformVersion::latest();
        let document = Document::try_from_create_transition(
            create,
            self.owner.id(),
            &BlockInfo::default(),
            &self.contract,
            &self
                .contract
                .document_type_for_name("reading")
                .expect("the reading type"),
            platform_version,
        )
        .expect("the create builds its document");
        self.store(&document);
    }

    /// Stores the reading at revision 2 holding `value`, as a replace to that revision writes it.
    fn store_replaced(&self, value: Value) {
        self.store_replaced_at(value, PlatformVersion::latest())
    }

    /// [`Self::store_replaced`], written at `platform_version`.
    fn store_replaced_at(&self, value: Value, platform_version: &PlatformVersion) {
        self.store_at(
            &Document::V0(DocumentV0 {
                id: Identifier::from(DOCUMENT),
                owner_id: self.owner.id(),
                properties: BTreeMap::from([("value".to_string(), value)]),
                revision: Some(2),
                ..Default::default()
            }),
            platform_version,
        );
    }

    /// The prover's proof of `transition`, made at the latest version and verified by
    /// `caller` with the fixture's contract.
    fn verify(
        &self,
        transition: &StateTransition,
        caller: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        self.verify_with(
            transition,
            PlatformVersion::latest(),
            caller,
            &self.contract,
        )
    }

    /// The proof of `transition` a prover at `producer` makes, verified by `caller` with
    /// `contract` as the copy of the contract it holds.
    fn verify_with(
        &self,
        transition: &StateTransition,
        producer: &PlatformVersion,
        caller: &PlatformVersion,
        contract: &DataContract,
    ) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
        let proof = self
            .drive
            .prove_state_transition(transition, None, producer)
            .expect("expected to prove the transition")
            .into_data()
            .expect("expected proof bytes");
        let contract = Arc::new(contract.clone());
        let known_contracts: &ContractLookupFn = &|_| Ok(Some(contract.clone()));
        Drive::verify_state_transition_was_executed_with_proof_for_query_version(
            transition,
            &BlockInfo::default(),
            &proof,
            known_contracts,
            producer,
            caller,
        )
    }
}

/// The value the proved reading holds.
fn proved_value(outcome: StateTransitionProofOutcome) -> Value {
    match outcome.into_result() {
        VerifiedDocuments(documents) => documents[&Identifier::from(DOCUMENT)]
            .as_ref()
            .expect("the reading is proved")
            .properties()
            .get("value")
            .cloned()
            .expect("the reading holds its value"),
        other => panic!("expected the documents, got {other:?}"),
    }
}

/// A `number` property a create carries as an integer is stored, and proved, as the float it
/// equals: the proof is of the create that wrote it.
#[test]
fn should_verify_a_create_carrying_an_integer_for_a_number() {
    let fixture = fixture();
    let (create, create_transition) = fixture.create(Value::U64(5));
    fixture.store_created(&create_transition);

    let (_, outcome) = fixture
        .verify(&create, PlatformVersion::latest())
        .expect("the create's proof verifies");
    assert!(outcome.is_execution_proved(), "{outcome:?}");
    assert_eq!(proved_value(outcome), Value::Float(5.0));
}

/// The same for a replace.
#[test]
fn should_verify_a_replace_carrying_an_integer_for_a_number() {
    let fixture = fixture();
    fixture.store_replaced(Value::I64(-7));

    let (_, outcome) = fixture
        .verify(&fixture.replace(Value::I64(-7)), PlatformVersion::latest())
        .expect("the replace's proof verifies");
    assert!(outcome.is_execution_proved(), "{outcome:?}");
    assert_eq!(proved_value(outcome), Value::Float(-7.0));
}

/// A negative zero is stored apart from a positive one, so a proved document holding one is
/// not what a create or a replace carrying the other wrote, either way round.
#[test]
fn should_refuse_a_document_holding_the_zero_of_the_other_sign() {
    for (stored, carried) in [(0.0, -0.0), (-0.0, 0.0)] {
        let fixture = fixture();
        let (_, stored_create) = fixture.create(Value::Float(stored));
        fixture.store_created(&stored_create);
        let (create, _) = fixture.create(Value::Float(carried));
        assert!(
            matches!(
                fixture.verify(&create, PlatformVersion::latest()),
                Err(Error::Proof(ProofError::IncorrectProof(_)))
            ),
            "a create of {carried:?} over a stored {stored:?}"
        );

        let fixture = self::fixture();
        fixture.store_replaced(Value::Float(stored));
        assert!(
            matches!(
                fixture.verify(
                    &fixture.replace(Value::Float(carried)),
                    PlatformVersion::latest()
                ),
                Err(Error::Proof(ProofError::IncorrectProof(_)))
            ),
            "a replace of {carried:?} over a stored {stored:?}"
        );

        // The zero of the stored sign verifies
        let (_, outcome) = fixture
            .verify(
                &fixture.replace(Value::Float(stored)),
                PlatformVersion::latest(),
            )
            .expect("the replace of the stored zero verifies");
        assert!(outcome.is_execution_proved());
    }
}

/// Generation 1, which protocol versions 14 and 15 select, compares by value as it shipped
/// (generation 0, before it, shares its body and its comparison): an integer is not the float
/// it is stored as, and the two zeros are equal.
#[test]
fn should_compare_by_value_in_the_generations_released_versions_select() {
    for caller_version in [14, 15] {
        let caller = PlatformVersion::get(caller_version).expect("a released version");

        let fixture = fixture();
        fixture.store_replaced(Value::U64(5));
        assert!(
            matches!(
                fixture.verify(&fixture.replace(Value::U64(5)), caller),
                Err(Error::Proof(ProofError::IncorrectProof(_)))
            ),
            "protocol version {caller_version}"
        );

        let fixture = self::fixture();
        fixture.store_replaced(Value::Float(0.0));
        let (_, outcome) = fixture
            .verify(&fixture.replace(Value::Float(-0.0)), caller)
            .unwrap_or_else(|error| {
                panic!("protocol version {caller_version} compares by value: {error:?}")
            });
        assert!(outcome.is_execution_proved());
    }
}

/// The caller's generation, not the producer's, selects the comparison: the latest caller reads
/// a proof made at protocol version 15 as the document type stores it.
#[test]
fn should_compare_an_older_producers_proof_as_the_latest_caller_does() {
    let producer = PlatformVersion::get(15).expect("a released version");
    let latest = PlatformVersion::latest();

    let fixture = fixture();
    fixture.store_replaced_at(Value::U64(5), producer);
    let (_, outcome) = fixture
        .verify_with(
            &fixture.replace(Value::U64(5)),
            producer,
            latest,
            &fixture.contract,
        )
        .expect("the replace's proof verifies");
    assert!(outcome.is_execution_proved(), "{outcome:?}");

    let fixture = self::fixture();
    fixture.store_replaced_at(Value::Float(0.0), producer);
    assert!(matches!(
        fixture.verify_with(
            &fixture.replace(Value::Float(-0.0)),
            producer,
            latest,
            &fixture.contract,
        ),
        Err(Error::Proof(ProofError::IncorrectProof(_)))
    ));
}

/// A copy of the contract from before an update added a member to an object cannot tell what
/// a write stored for that member: read with it, the proved document leaves the member out, so
/// the create that carried it is not proved by that copy. With the contract the create was made
/// under, it is.
#[test]
fn should_refuse_a_member_the_callers_copy_of_the_contract_does_not_declare() {
    let reading = |meta: serde_json::Value| {
        json!({
            "type": "object",
            "documentsMutable": true,
            "properties": {
                "value": { "type": "number", "position": 0 },
                "meta": {
                    "type": "object",
                    "position": 1,
                    "properties": meta,
                    "required": ["level"],
                    "additionalProperties": false
                }
            },
            "required": ["value"],
            "additionalProperties": false
        })
    };
    let before_the_update = reading_contract(
        1,
        reading(json!({ "level": { "type": "number", "position": 0 } })),
    );
    let fixture = fixture_with(reading_contract(
        2,
        reading(json!({
            "level": { "type": "number", "position": 0 },
            "unit": { "type": "string", "maxLength": 10, "position": 1 }
        })),
    ));
    let (create, create_transition) = fixture.create_with(BTreeMap::from([
        ("value".to_string(), Value::Float(5.0)),
        (
            "meta".to_string(),
            Value::Map(vec![
                (Value::Text("level".to_string()), Value::Float(2.0)),
                (
                    Value::Text("unit".to_string()),
                    Value::Text("kg".to_string()),
                ),
            ]),
        ),
    ]));
    fixture.store_created(&create_transition);
    let latest = PlatformVersion::latest();

    let (_, outcome) = fixture
        .verify(&create, latest)
        .expect("the create's proof verifies with its contract");
    assert!(outcome.is_execution_proved(), "{outcome:?}");

    assert!(matches!(
        fixture.verify_with(&create, latest, latest, &before_the_update),
        Err(Error::Proof(ProofError::IncorrectProof(_)))
    ));
}

/// A reading type with an optional `meta` object, none of whose members is required, one of
/// them an object itself.
fn fixture_with_meta() -> Fixture {
    fixture_with_meta_required(false)
}

/// The same type, with `meta` itself required when `meta_required`: a required object is
/// stored without the marker that says an optional one is present.
fn fixture_with_meta_required(meta_required: bool) -> Fixture {
    let required: &[&str] = if meta_required {
        &["value", "meta"]
    } else {
        &["value"]
    };
    fixture_with(reading_contract(
        1,
        json!({
            "type": "object",
            "documentsMutable": true,
            "properties": {
                "value": { "type": "number", "position": 0 },
                "meta": {
                    "type": "object",
                    "position": 1,
                    "properties": {
                        "tag": { "type": "string", "maxLength": 10, "position": 0 },
                        "inner": {
                            "type": "object",
                            "position": 1,
                            "properties": {
                                "note": { "type": "string", "maxLength": 10, "position": 0 }
                            },
                            "additionalProperties": false
                        }
                    },
                    "additionalProperties": false
                }
            },
            "required": required,
            "additionalProperties": false
        }),
    ))
}

/// The properties of a reading whose `meta` is `meta`, or that has none.
fn reading_with_meta(meta: Option<Value>) -> BTreeMap<String, Value> {
    let mut data = BTreeMap::from([("value".to_string(), Value::Float(5.0))]);
    if let Some(meta) = meta {
        data.insert("meta".to_string(), meta);
    }
    data
}

/// The forms of a `meta` that holds no value: none at all, an object without members, and an
/// object whose only member is an object without members. A document stores the three apart,
/// and reads all of them back as no `meta`.
fn metas_without_a_value() -> [Option<Value>; 3] {
    [
        None,
        Some(platform_value!({})),
        Some(platform_value!({ "inner": {} })),
    ]
}

/// A create or a replace carrying an object without members is stored with the object, which
/// reads back as no property at all. Its proof is of the write that stored it, and the proved
/// document is returned as any read gives it, without the object.
#[test]
fn should_verify_a_create_or_a_replace_carrying_an_object_without_members() {
    for meta in metas_without_a_value() {
        let fixture = fixture_with_meta();
        let (create, create_transition) = fixture.create_with(reading_with_meta(meta.clone()));
        fixture.store_created(&create_transition);
        let (_, outcome) = fixture
            .verify(&create, PlatformVersion::latest())
            .unwrap_or_else(|error| panic!("the create of {meta:?} verifies: {error:?}"));
        assert!(outcome.is_execution_proved(), "{outcome:?}");
        let VerifiedDocuments(documents) = outcome.into_result() else {
            panic!("expected the documents");
        };
        let proved = documents[&Identifier::from(DOCUMENT)]
            .as_ref()
            .expect("the reading is proved");
        assert_eq!(proved.properties().get("meta"), None, "{meta:?}");

        let fixture = fixture_with_meta();
        fixture.store_at(
            &Document::V0(DocumentV0 {
                id: Identifier::from(DOCUMENT),
                owner_id: fixture.owner.id(),
                properties: reading_with_meta(meta.clone()),
                revision: Some(2),
                ..Default::default()
            }),
            PlatformVersion::latest(),
        );
        let replace = fixture.batch(DocumentTransition::Replace(DocumentReplaceTransition::V0(
            DocumentReplaceTransitionV0 {
                base: fixture.base(),
                revision: 2,
                data: reading_with_meta(meta.clone()),
            },
        )));
        let (_, outcome) = fixture
            .verify(&replace, PlatformVersion::latest())
            .unwrap_or_else(|error| panic!("the replace of {meta:?} verifies: {error:?}"));
        assert!(outcome.is_execution_proved(), "{outcome:?}");
    }
}

/// A required object takes its own path through the serializer and the comparison, so its two
/// forms without a value are checked there too: each verifies as the write that stored it, and
/// neither as the write of the other.
#[test]
fn should_compare_a_required_object_without_members_as_stored() {
    let forms = [platform_value!({}), platform_value!({ "inner": {} })];
    for (stored_index, stored) in forms.iter().enumerate() {
        for (carried_index, carried) in forms.iter().enumerate() {
            let fixture = fixture_with_meta_required(true);
            let (_, stored_create) = fixture.create_with(reading_with_meta(Some(stored.clone())));
            fixture.store_created(&stored_create);
            let (create, _) = fixture.create_with(reading_with_meta(Some(carried.clone())));
            let verified = fixture.verify(&create, PlatformVersion::latest());
            if stored_index == carried_index {
                let (_, outcome) = verified.unwrap_or_else(|error| {
                    panic!("the create of {carried:?} verifies: {error:?}")
                });
                assert!(outcome.is_execution_proved(), "{outcome:?}");
            } else {
                assert!(
                    matches!(verified, Err(Error::Proof(ProofError::IncorrectProof(_)))),
                    "a create of {carried:?} over a stored {stored:?}: {verified:?}"
                );
            }
        }
    }
}

/// The three forms are stored apart, so a proved document that stores one is not what a create
/// carrying another wrote, though all three read back the same.
#[test]
fn should_refuse_a_document_storing_another_form_of_an_object_without_members() {
    for (stored_index, stored) in metas_without_a_value().into_iter().enumerate() {
        for (carried_index, carried) in metas_without_a_value().into_iter().enumerate() {
            if stored_index == carried_index {
                continue;
            }
            let fixture = fixture_with_meta();
            let (_, stored_create) = fixture.create_with(reading_with_meta(stored.clone()));
            fixture.store_created(&stored_create);
            let (create, _) = fixture.create_with(reading_with_meta(carried.clone()));
            assert!(
                matches!(
                    fixture.verify(&create, PlatformVersion::latest()),
                    Err(Error::Proof(ProofError::IncorrectProof(_)))
                ),
                "a create of {carried:?} over a stored {stored:?}"
            );
        }
    }
}

/// Generation 1, which protocol versions 14 and 15 select, compares the document as it reads
/// back, as it shipped: a create carrying an object without members is refused, and one
/// carrying no object is taken for the write of a document that stores an empty one.
#[test]
fn should_compare_an_object_without_members_as_read_in_the_generations_released_versions_select() {
    for caller_version in [14, 15] {
        let caller = PlatformVersion::get(caller_version).expect("a released version");

        let fixture = fixture_with_meta();
        let (create, create_transition) =
            fixture.create_with(reading_with_meta(Some(platform_value!({}))));
        fixture.store_created(&create_transition);
        assert!(
            matches!(
                fixture.verify(&create, caller),
                Err(Error::Proof(ProofError::IncorrectProof(_)))
            ),
            "protocol version {caller_version}"
        );

        let (create_without_meta, _) = fixture.create_with(reading_with_meta(None));
        let (_, outcome) = fixture
            .verify(&create_without_meta, caller)
            .unwrap_or_else(|error| {
                panic!("protocol version {caller_version} compares as read: {error:?}")
            });
        assert!(outcome.is_execution_proved());
    }
}

/// The stored bytes are compared wherever the proof is read as items, which is every proof that
/// carries the owner's balance: one a node at protocol version 15 makes verifies as the latest
/// node's does. A proof made before protocol version 14 carries no balance and is read as a
/// document, so it is compared as read, as before.
#[test]
fn should_compare_an_object_without_members_as_stored_in_a_proof_read_as_items() {
    let latest = PlatformVersion::latest();
    let with_an_empty_meta = reading_with_meta(Some(platform_value!({})));

    let fixture = fixture_with_meta();
    let (create, create_transition) = fixture.create_with(with_an_empty_meta);
    fixture.store_created(&create_transition);
    let (create_without_meta, _) = fixture.create_with(reading_with_meta(None));

    let producer = PlatformVersion::get(15).expect("a released version");
    let (_, outcome) = fixture
        .verify_with(&create, producer, latest, &fixture.contract)
        .expect("the create's proof verifies");
    assert!(outcome.is_execution_proved(), "{outcome:?}");
    assert!(matches!(
        fixture.verify_with(&create_without_meta, producer, latest, &fixture.contract),
        Err(Error::Proof(ProofError::IncorrectProof(_)))
    ));

    let producer = PlatformVersion::get(13).expect("a released version");
    assert!(matches!(
        fixture.verify_with(&create, producer, latest, &fixture.contract),
        Err(Error::Proof(ProofError::IncorrectProof(_)))
    ));
    let (_, outcome) = fixture
        .verify_with(&create_without_meta, producer, latest, &fixture.contract)
        .expect("a proof made before protocol version 14 is compared as read");
    assert!(outcome.is_execution_proved(), "{outcome:?}");
}
