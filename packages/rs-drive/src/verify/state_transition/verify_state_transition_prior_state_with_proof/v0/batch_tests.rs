//! The state before a batch of one document or token item, read from the proof a node makes of
//! the batch's keys before its block is committed.

use crate::drive::tokens::paths::token_balances_path_vec;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::state_transition::verify_state_transition_was_executed_with_proof::multi_item_tests::{
    batch, Fixture, OWNER, SHAPES,
};
use crate::verify::RootHash;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::document::Document;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, DocumentTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::state_transition::batch_transition::document_create_transition::DocumentFromCreateTransition;
use dpp::state_transition::batch_transition::document_replace_transition::{
    DocumentReplaceTransition, DocumentReplaceTransitionV0,
};
use dpp::state_transition::batch_transition::{
    BatchTransition, BatchTransitionV0, BatchTransitionV1,
};
use dpp::state_transition::proof_result::{
    BatchItemResult, EntryState, StateEntry, StateKey, StateTransitionProofGuarantee,
    StateTransitionProofOutcome, StateTransitionProofResult, StateValue,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb::Element;

/// What the reader makes of `proof` for `state_transition`, with the fixture's contract known
/// and the fixture's version as both the producer's and the caller's.
fn read(
    fixture: &Fixture,
    state_transition: &StateTransition,
    proof: &[u8],
) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
    Drive::verify_state_transition_prior_state_with_proof(
        state_transition,
        &BlockInfo::default(),
        proof,
        &|id| Ok((*id == fixture.contract.id()).then(|| fixture.contract.clone())),
        &fixture.version,
        &fixture.version,
    )
}

/// The one item's keys the reader finds in the proof a node makes of `state_transition`, with
/// the balance of the batch's owner. The proof is of the fixture's state as it stands.
fn item_and_owner_balance(
    fixture: &Fixture,
    state_transition: &StateTransition,
) -> (BatchItemResult, Option<u64>) {
    let proof = fixture.proof(state_transition);
    let (root_hash, outcome) = read(fixture, state_transition, &proof)
        .expect("expected the proof to verify")
        .expect("expected the batch to be read");
    assert_eq!(
        root_hash,
        fixture
            .drive
            .grove
            .root_hash(None, &fixture.version.drive.grove_version)
            .unwrap()
            .unwrap()
    );
    // The state before a batch is no evidence that it executed
    assert_eq!(
        outcome.guarantee(),
        StateTransitionProofGuarantee::AffectedState
    );
    let owner_balance = outcome.owner_balance();
    let StateTransitionProofResult::VerifiedBatchFinalState(mut state) = outcome.into_result()
    else {
        panic!("expected the keys of a batch");
    };
    assert!(state.batch_entries.is_empty());
    assert_eq!(state.items.len(), 1);
    (state.items.remove(0), owner_balance)
}

#[test]
fn should_read_every_key_of_an_item_as_absent_before_the_item_wrote_it() {
    let fixture = Fixture::new();
    for shape in SHAPES {
        let item = fixture.item(shape, 3);
        let (read, owner_balance) = item_and_owner_balance(&fixture, &batch(vec![item.clone()]));

        assert_eq!(read.item_index, 0, "{shape}");
        assert_eq!(read.kind, item.borrow_as_ref().into(), "{shape}");
        assert!(!read.entries.is_empty(), "{shape}");
        assert!(
            read.entries
                .iter()
                .all(|entry| entry.state == EntryState::Absent),
            "{shape}: {:?}",
            read.entries
        );
        // The owner exists before its batch, and pays for it in the batch's block
        assert_eq!(owner_balance, Some(1234), "{shape}");
    }
}

#[test]
fn should_read_the_document_and_the_balance_an_item_finds_before_it() {
    let fixture = Fixture::new();

    // The document a replace or a delete would find: its keys are the ones a create of the
    // same document names
    let document = store_created(&fixture, "doc", 4);

    let (read, _) = item_and_owner_balance(&fixture, &batch(vec![fixture.item("doc", 4)]));
    assert_eq!(
        read.entries,
        vec![StateEntry {
            key: StateKey::Document {
                contract_id: fixture.contract.id(),
                document_type: "doc".to_string(),
                document_id: Identifier::new([4; 32]),
                contested: false,
            },
            state: EntryState::Value(StateValue::Document(Box::new(document))),
        }]
    );

    // The token balance a transfer spends from
    let token_id = fixture.contract.token_id(0).unwrap();
    fixture.insert(
        token_balances_path_vec(token_id.to_buffer()),
        OWNER.as_bytes(),
        Element::new_sum_item(17),
    );
    let (read, _) = item_and_owner_balance(&fixture, &batch(vec![fixture.item("transfer", 5)]));
    assert!(read.entries.contains(&StateEntry {
        key: StateKey::TokenBalance {
            token_id,
            identity_id: OWNER,
        },
        state: EntryState::Value(StateValue::TokenAmount(17)),
    }));
    assert!(read.entries.contains(&StateEntry {
        key: StateKey::TokenBalance {
            token_id,
            identity_id: Identifier::new([5; 32]),
        },
        state: EntryState::Absent,
    }));
}

#[test]
fn should_read_an_owner_created_in_the_batches_own_block_as_having_no_balance() {
    let fixture = Fixture::new();
    let state_transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::new([99; 32]),
        transitions: vec![fixture.item("doc", 6)],
        ..Default::default()
    }));

    let (read, owner_balance) = item_and_owner_balance(&fixture, &state_transition);

    assert_eq!(owner_balance, None);
    assert_eq!(read.entries.len(), 1);
    assert_eq!(read.entries[0].state, EntryState::Absent);
}

#[test]
fn should_read_a_batch_in_the_older_wire_form_as_the_newer_one() {
    let fixture = Fixture::new();
    let item = fixture.item("doc", 7);
    let BatchedTransition::Document(document_transition) = item.clone() else {
        unreachable!()
    };
    let older = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
        owner_id: OWNER,
        transitions: vec![document_transition],
        ..Default::default()
    }));

    assert_eq!(
        item_and_owner_balance(&fixture, &older),
        item_and_owner_balance(&fixture, &batch(vec![item]))
    );
}

#[test]
fn should_not_read_a_batch_of_several_items() {
    let fixture = Fixture::new();
    let several = batch(vec![fixture.item("doc", 1), fixture.item("mint", 2)]);

    assert!(!Drive::state_transition_prior_state_is_readable(&several, &fixture.version).unwrap());
    // Answered from the batch alone: no contract is looked up and the proof is not read
    assert!(Drive::verify_state_transition_prior_state_with_proof(
        &several,
        &BlockInfo::default(),
        &[],
        &|_| panic!("unexpected lookup"),
        &fixture.version,
        &fixture.version,
    )
    .expect("expected no error")
    .is_none());
}

#[test]
fn should_read_a_batch_only_when_the_caller_and_the_producer_both_read_one() {
    let fixture = Fixture::new();
    let state_transition = batch(vec![fixture.item("doc", 8)]);
    let proof = fixture.proof(&state_transition);
    let before = PlatformVersion::get(15).unwrap();
    let read_with = |producer: &PlatformVersion, caller: &PlatformVersion| {
        Drive::verify_state_transition_prior_state_with_proof(
            &state_transition,
            &BlockInfo::default(),
            &proof,
            &|id| Ok((*id == fixture.contract.id()).then(|| fixture.contract.clone())),
            producer,
            caller,
        )
        .expect("expected no error")
    };

    assert!(
        Drive::state_transition_prior_state_is_readable(&state_transition, &fixture.version)
            .unwrap()
    );
    assert!(read_with(&fixture.version, &fixture.version).is_some());

    // A caller at protocol version 15 reads no state before a block
    assert!(!Drive::state_transition_prior_state_is_readable(&state_transition, before).unwrap());
    assert!(read_with(&fixture.version, before).is_none());
    // A node at protocol version 15 proves no state before a block, so a proof it is said to
    // have made of one is not read
    assert!(read_with(before, &fixture.version).is_none());
}

/// Stores the document the fixture's create of `shape` numbered `n` writes.
fn store_created(fixture: &Fixture, shape: &str, n: u8) -> Document {
    let BatchedTransition::Document(DocumentTransition::Create(create)) = fixture.item(shape, n)
    else {
        unreachable!()
    };
    let document = Document::try_from_create_transition(
        &create,
        OWNER,
        &BlockInfo::default(),
        &fixture.contract,
        &fixture.contract.document_type_for_name(shape).unwrap(),
        &fixture.version,
    )
    .unwrap();
    fixture.store_document(&document, shape);
    document
}

#[test]
fn should_refuse_a_proof_of_other_keys_than_the_items() {
    let fixture = Fixture::new();
    store_created(&fixture, "doc", 9);
    store_created(&fixture, "doc", 10);
    let state_transition = batch(vec![fixture.item("doc", 9)]);

    // A proof of another document of the same type says nothing of this one
    let of_another_document = fixture.proof(&batch(vec![fixture.item("doc", 10)]));
    assert!(read(&fixture, &state_transition, &of_another_document).is_err());

    // Nor does a proof of keys elsewhere in the state
    let of_another_kind = fixture.proof(&batch(vec![fixture.item("mint", 9)]));
    assert!(read(&fixture, &state_transition, &of_another_kind).is_err());

    // Its own proof is read
    let own = fixture.proof(&state_transition);
    assert!(read(&fixture, &state_transition, &own).unwrap().is_some());
}

#[test]
fn should_read_one_proof_of_an_empty_document_type_as_the_absence_of_any_of_its_documents() {
    let fixture = Fixture::new();
    // No document of the type exists, so the proof of one document's keys shows a tree that
    // holds nothing: it is as much a proof that any other document of the type is absent
    let of_one = fixture.proof(&batch(vec![fixture.item("doc", 10)]));
    let (_, outcome) = read(&fixture, &batch(vec![fixture.item("doc", 9)]), &of_one)
        .expect("expected the proof to verify")
        .expect("expected the batch to be read");

    let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result() else {
        panic!("expected the keys of a batch");
    };
    assert_eq!(state.items[0].entries[0].state, EntryState::Absent);
}

#[test]
fn should_refuse_a_batch_whose_keys_the_producer_builds_in_a_way_this_build_does_not_know() {
    let fixture = Fixture::new();
    let state_transition = batch(vec![fixture.item("doc", 12)]);
    let proof = fixture.proof(&state_transition);
    // A producer that builds a document's query with a generation this build has not
    let mut producer = fixture.version.clone();
    producer
        .drive
        .methods
        .document
        .query
        .single_document_path_query = 255;

    let error = Drive::verify_state_transition_prior_state_with_proof(
        &state_transition,
        &BlockInfo::default(),
        &proof,
        &|id| Ok((*id == fixture.contract.id()).then(|| fixture.contract.clone())),
        &producer,
        &fixture.version,
    )
    .expect_err("an unknown generation is not the same as a batch that is not read");

    assert!(
        matches!(
            error,
            Error::Drive(DriveError::UnknownVersionMismatch { received: 255, .. })
        ),
        "{error}"
    );
}

#[test]
fn should_not_read_a_batch_the_prover_refuses_to_prove() {
    let fixture = Fixture::new();
    // A type that stores no documents takes a create and its own delete, not a replace
    let replace = BatchedTransition::Document(DocumentTransition::Replace(
        DocumentReplaceTransition::V0(DocumentReplaceTransitionV0 {
            base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                id: Identifier::new([13; 32]),
                identity_contract_nonce: 13,
                document_type_name: "like".to_string(),
                data_contract_id: fixture.contract.id(),
            }),
            revision: 2,
            data: Default::default(),
        }),
    ));
    let state_transition = batch(vec![replace]);

    // No node makes a proof of it
    let proved = fixture
        .drive
        .prove_state_transition(&state_transition, None, &fixture.version)
        .expect("expected the prover to answer");
    assert!(!proved.is_valid());

    // So a proof said to be of it is not read: the answer comes without reading it
    assert!(read(&fixture, &state_transition, &[])
        .expect("expected no error")
        .is_none());
}

#[test]
fn should_refuse_a_batch_whose_contract_the_caller_does_not_know() {
    let fixture = Fixture::new();
    let state_transition = batch(vec![fixture.item("doc", 11)]);
    let proof = fixture.proof(&state_transition);

    let error = Drive::verify_state_transition_prior_state_with_proof(
        &state_transition,
        &BlockInfo::default(),
        &proof,
        &|_| Ok(None),
        &fixture.version,
        &fixture.version,
    )
    .expect_err("a batch of an unknown contract cannot be read");

    assert!(
        matches!(error, Error::Proof(ProofError::UnknownContract(_))),
        "{error}"
    );
}
