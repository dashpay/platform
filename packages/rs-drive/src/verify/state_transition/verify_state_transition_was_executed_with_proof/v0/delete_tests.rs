//! Proofs of a delete by id on a document type without permissions. Such a proof holds the
//! document's absence and nothing of what removed it: the same absence is there when the
//! document never existed, or when a moderator, a `ttl`, a consuming create or an earlier delete
//! removed it. By the rules of protocol version 16 it proves the affected state, as an erase's
//! proof and a delete's on a type with permissions do.

use super::*;
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::document::DocumentV0;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::platform_value::platform_value;
use dpp::platform_value::string_encoding::Encoding;
use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::DocumentDeleteTransitionV0;
use dpp::state_transition::batch_transition::batched_transition::DocumentDeleteTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};
use std::sync::Arc;

const NOTE: [u8; 32] = [0x81; 32];
const NEVER_CREATED: [u8; 32] = [0x82; 32];

/// A drive holding one note of a type its owners delete from and that has no permissions, and
/// the identity that owns the note.
struct Fixture {
    drive: Drive,
    contract: DataContract,
    owner: Identity,
}

fn fixture() -> Fixture {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let contract = DataContract::from_value(
        platform_value!({
            "$formatVersion": "1",
            "id": Identifier::from([0x83; 32]).to_string(Encoding::Base58),
            "ownerId": Identifier::from([0x84; 32]).to_string(Encoding::Base58),
            "version": 1,
            "config": { "$formatVersion": "1" },
            "documentSchemas": {
                "note": {
                    "type": "object",
                    "canBeDeleted": true,
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 }
                    },
                    "additionalProperties": false
                }
            }
        }),
        true,
        platform_version,
    )
    .expect("the contract registers");
    drive
        .insert_contract(
            &contract,
            BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the contract");
    let owner = Identity::random_identity(2, Some(81), platform_version)
        .expect("expected a random identity");
    drive
        .add_new_identity(
            owner.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to add the owner");
    let note = Document::V0(DocumentV0 {
        id: Identifier::from(NOTE),
        owner_id: owner.id(),
        properties: BTreeMap::from([("text".to_string(), Value::Text("hi".to_string()))]),
        revision: Some(1),
        ..Default::default()
    });
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&note, None)),
                    owner_id: None,
                },
                contract: &contract,
                document_type: contract
                    .document_type_for_name("note")
                    .expect("the note type"),
            },
            false,
            BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to insert the note");
    Fixture {
        drive,
        contract,
        owner,
    }
}

impl Fixture {
    /// Removes the note, as the execution of its delete does.
    fn delete_the_note(&self) {
        self.drive
            .delete_document_for_contract(
                Identifier::from(NOTE),
                &self.contract,
                "note",
                BlockInfo::default(),
                true,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to delete the note");
    }

    fn delete_of(&self, id: [u8; 32]) -> StateTransition {
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id: self.owner.id(),
            transitions: vec![DocumentTransition::Delete(DocumentDeleteTransition::V0(
                DocumentDeleteTransitionV0 {
                    base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                        id: Identifier::from(id),
                        identity_contract_nonce: 1,
                        document_type_name: "note".to_string(),
                        data_contract_id: self.contract.id(),
                    }),
                },
            ))],
            ..Default::default()
        }))
    }

    /// The proof a node at `producer` makes of `transition`, verified by a client at `caller`.
    fn verify(
        &self,
        transition: &StateTransition,
        producer: &PlatformVersion,
        caller: &PlatformVersion,
    ) -> Result<StateTransitionProofOutcome, Error> {
        let proof = self
            .drive
            .prove_state_transition(transition, None, producer)
            .expect("expected to prove the transition")
            .into_data()
            .expect("expected proof bytes");
        let contract = Arc::new(self.contract.clone());
        let known_contracts: &ContractLookupFn = &|_| Ok(Some(contract.clone()));
        Drive::verify_state_transition_was_executed_with_proof_for_query_version(
            transition,
            &BlockInfo::default(),
            &proof,
            known_contracts,
            producer,
            caller,
        )
        .map(|(_, outcome)| outcome)
    }
}

#[test]
fn should_prove_a_delete_on_a_type_without_permissions_as_the_affected_state() {
    let latest = PlatformVersion::latest();
    let fixture = fixture();
    fixture.delete_the_note();
    let outcome = fixture
        .verify(&fixture.delete_of(NOTE), latest, latest)
        .expect("the delete verifies");
    assert!(
        !outcome.is_execution_proved(),
        "the note's absence does not say what removed it: {outcome:?}"
    );
    assert_eq!(outcome.owner_balance(), Some(fixture.owner.balance()));
    assert_eq!(
        outcome.into_result(),
        VerifiedDocuments(BTreeMap::from([(Identifier::from(NOTE), None)]))
    );
}

/// Nothing executed here, and the proof is what an executed delete leaves: it verifies, and
/// must not be reported as proof that this delete ran.
#[test]
fn should_prove_a_delete_of_a_document_that_never_existed_as_the_affected_state() {
    let latest = PlatformVersion::latest();
    let fixture = fixture();
    let outcome = fixture
        .verify(&fixture.delete_of(NEVER_CREATED), latest, latest)
        .expect("the absence verifies");
    assert!(
        !outcome.is_execution_proved(),
        "no delete of this document ever ran: {outcome:?}"
    );
    assert_eq!(outcome.owner_balance(), Some(fixture.owner.balance()));
    assert_eq!(
        outcome.into_result(),
        VerifiedDocuments(BTreeMap::from([(Identifier::from(NEVER_CREATED), None)]))
    );
}

#[test]
fn should_refuse_a_delete_whose_document_is_still_stored() {
    let latest = PlatformVersion::latest();
    let fixture = fixture();
    let verified = fixture.verify(&fixture.delete_of(NOTE), latest, latest);
    assert!(
        matches!(&verified, Err(Error::Proof(ProofError::IncorrectProof(message)))
            if message.contains("contained document after delete")),
        "expected the proof to be refused, got {verified:?}"
    );
}

/// The outcome changes only by the rules of protocol version 16, the caller's or the
/// producer's. Before it no wait carries the receipt that proves a delete executed, so a strict
/// wait still has the absence alone to accept one by, as those versions shipped.
#[test]
fn should_keep_the_outcome_of_a_delete_before_protocol_version_16() {
    let fixture = fixture();
    fixture.delete_the_note();
    let delete = fixture.delete_of(NOTE);
    for (producer, caller, proves_execution) in [
        (13, 13, true),
        (14, 14, true),
        (15, 15, true),
        (15, 14, true),
        (16, 15, false),
        (15, 16, false),
        (16, 16, false),
    ] {
        let version = |number| PlatformVersion::get(number).expect("expected the version");
        let outcome = fixture
            .verify(&delete, version(producer), version(caller))
            .unwrap_or_else(|error| {
                panic!("producer {producer}, caller {caller}: expected the proof to verify, got {error:?}")
            });
        assert_eq!(
            outcome.is_execution_proved(),
            proves_execution,
            "producer {producer}, caller {caller}: {outcome:?}"
        );
    }
}
