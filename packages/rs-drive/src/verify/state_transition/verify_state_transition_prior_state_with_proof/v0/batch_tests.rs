//! The state before a batch of document and token items, read from the proof a node makes of
//! the batch's keys before its block is committed.

use crate::drive::balances::balance_path_vec;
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
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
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

/// The root of the fixture's state as it stands.
fn root_of(fixture: &Fixture) -> RootHash {
    fixture
        .drive
        .grove
        .root_hash(None, &fixture.version.drive.grove_version)
        .unwrap()
        .unwrap()
}

/// Each item's keys the reader finds in `proof`, a proof a node made of `state_transition`
/// when the fixture's state had the root `root`, with the balance of the batch's owner.
fn items_and_owner_balance_in(
    fixture: &Fixture,
    state_transition: &StateTransition,
    proof: &[u8],
    root: RootHash,
) -> (Vec<BatchItemResult>, Option<u64>) {
    let (root_hash, outcome) = read(fixture, state_transition, proof)
        .expect("expected the proof to verify")
        .expect("expected the batch to be read");
    assert_eq!(root_hash, root);
    // The state before a batch is no evidence that it executed
    assert_eq!(
        outcome.guarantee(),
        StateTransitionProofGuarantee::AffectedState
    );
    let owner_balance = outcome.owner_balance();
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result() else {
        panic!("expected the keys of a batch");
    };
    assert!(state.batch_entries.is_empty());
    // One result per item, in the order the batch was signed in
    let StateTransition::Batch(batch) = state_transition else {
        panic!("expected a batch");
    };
    assert_eq!(state.items.len(), batch.transitions_len());
    for (index, (read, item)) in state.items.iter().zip(batch.transitions_iter()).enumerate() {
        assert_eq!(usize::from(read.item_index), index);
        assert_eq!(read.kind, item.into());
    }
    (state.items, owner_balance)
}

/// Each item's keys the reader finds in the proof a node makes of `state_transition`, with
/// the balance of the batch's owner. The proof is of the fixture's state as it stands.
fn items_and_owner_balance(
    fixture: &Fixture,
    state_transition: &StateTransition,
) -> (Vec<BatchItemResult>, Option<u64>) {
    let proof = fixture.proof(state_transition);
    items_and_owner_balance_in(fixture, state_transition, &proof, root_of(fixture))
}

/// The one item's keys the reader finds in the proof a node makes of `state_transition`, with
/// the balance of the batch's owner. The proof is of the fixture's state as it stands.
fn item_and_owner_balance(
    fixture: &Fixture,
    state_transition: &StateTransition,
) -> (BatchItemResult, Option<u64>) {
    let (mut items, owner_balance) = items_and_owner_balance(fixture, state_transition);
    assert_eq!(items.len(), 1);
    (items.remove(0), owner_balance)
}

/// What the reader of an executed batch makes of `proof`: the state after the batch.
fn read_as_executed(
    fixture: &Fixture,
    state_transition: &StateTransition,
    proof: &[u8],
) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
    Drive::verify_state_transition_was_executed_with_proof(
        state_transition,
        &BlockInfo::default(),
        proof,
        &|id| Ok((*id == fixture.contract.id()).then(|| fixture.contract.clone())),
        &fixture.version,
    )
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

/// The fixture's token balances tree.
fn token_balances(fixture: &Fixture) -> Vec<Vec<u8>> {
    token_balances_path_vec(fixture.contract.token_id(0).unwrap().to_buffer())
}

/// The entry of the token balance `identity_id` holds, `None` for none.
fn token_balance_entry(
    fixture: &Fixture,
    identity_id: Identifier,
    held: Option<u64>,
) -> StateEntry {
    StateEntry {
        key: StateKey::TokenBalance {
            token_id: fixture.contract.token_id(0).unwrap(),
            identity_id,
        },
        state: held.map_or(EntryState::Absent, |amount| {
            EntryState::Value(StateValue::TokenAmount(amount))
        }),
    }
}

/// The entry of the fixture's document of type `doc` numbered `n`, `None` for none.
fn document_entry(fixture: &Fixture, n: u8, document: Option<Document>) -> StateEntry {
    StateEntry {
        key: StateKey::Document {
            contract_id: fixture.contract.id(),
            document_type: "doc".to_string(),
            document_id: Identifier::new([n; 32]),
            contested: false,
        },
        state: document.map_or(EntryState::Absent, |document| {
            EntryState::Value(StateValue::Document(Box::new(document)))
        }),
    }
}

#[test]
fn should_read_the_state_before_and_after_the_block_of_a_batch_of_several_items() {
    let fixture = Fixture::new();
    let recipient = Identifier::new([5; 32]);
    // Before the block the owner holds 17 tokens, and neither the document nor a balance of
    // the recipient exists
    fixture.insert(
        token_balances(&fixture),
        OWNER.as_bytes(),
        Element::new_sum_item(17),
    );
    let state_transition = batch(vec![fixture.item("doc", 4), fixture.item("transfer", 5)]);
    assert!(
        Drive::state_transition_prior_state_is_readable(&state_transition, &fixture.version)
            .unwrap()
    );
    let root_before = root_of(&fixture);
    let before = fixture.proof(&state_transition);

    // What the batch's block does: the document, the token moved, and the fee off the owner's
    // credits
    let document = store_created(&fixture, "doc", 4);
    fixture.insert(
        token_balances(&fixture),
        OWNER.as_bytes(),
        Element::new_sum_item(16),
    );
    fixture.insert(
        token_balances(&fixture),
        recipient.as_bytes(),
        Element::new_sum_item(1),
    );
    fixture.insert(
        balance_path_vec(),
        OWNER.as_bytes(),
        Element::new_sum_item(1000),
    );
    let after = fixture.proof(&state_transition);
    assert_ne!(root_of(&fixture), root_before);

    // The proof made before the block: the state the block before it left
    let (items_before, owner_balance_before) =
        items_and_owner_balance_in(&fixture, &state_transition, &before, root_before);
    assert_eq!(owner_balance_before, Some(1234));
    assert_eq!(
        items_before[0].entries,
        vec![document_entry(&fixture, 4, None)]
    );
    assert_eq!(items_before[1].entries.len(), 2);
    assert!(items_before[1]
        .entries
        .contains(&token_balance_entry(&fixture, OWNER, Some(17))));
    assert!(items_before[1]
        .entries
        .contains(&token_balance_entry(&fixture, recipient, None)));

    // The proof made after it, as a wait for the batch is answered: the same keys, in the
    // same shape, with what the block left
    let (root_after, executed) = read_as_executed(&fixture, &state_transition, &after)
        .expect("expected the proof of the executed batch to verify");
    assert_eq!(root_after, root_of(&fixture));
    assert_eq!(executed.owner_balance(), Some(1000));
    let StateTransitionProofResult::VerifiedBatchFinalState(state_after) = executed.into_result()
    else {
        panic!("expected the keys of a batch");
    };
    assert_eq!(
        state_after.items[0].entries,
        vec![document_entry(&fixture, 4, Some(document))]
    );
    assert!(state_after.items[1]
        .entries
        .contains(&token_balance_entry(&fixture, OWNER, Some(16))));
    assert!(state_after.items[1].entries.contains(&token_balance_entry(
        &fixture,
        recipient,
        Some(1)
    )));
    for (before, after) in items_before.iter().zip(&state_after.items) {
        assert_eq!(before.item_index, after.item_index);
        assert_eq!(before.kind, after.kind);
        assert_eq!(
            before
                .entries
                .iter()
                .map(|entry| &entry.key)
                .collect::<Vec<_>>(),
            after
                .entries
                .iter()
                .map(|entry| &entry.key)
                .collect::<Vec<_>>()
        );
    }

    // Neither proof stands for the other block: each is of its own root
    let (root_of_after_read_as_before, _) = read(&fixture, &state_transition, &after)
        .expect("expected the proof to verify")
        .expect("expected the batch to be read");
    assert_eq!(root_of_after_read_as_before, root_after);
    assert_ne!(root_of_after_read_as_before, root_before);
}

#[test]
fn should_give_items_that_name_one_key_its_state_before_the_block() {
    let fixture = Fixture::new();
    fixture.insert(
        token_balances(&fixture),
        OWNER.as_bytes(),
        Element::new_sum_item(17),
    );
    // Two transfers out of the same balance: the second spends from what the first left, and
    // the state before the block holds neither
    let state_transition = batch(vec![
        fixture.item("transfer", 1),
        fixture.item("transfer", 2),
    ]);

    let (items, _) = items_and_owner_balance(&fixture, &state_transition);

    for (item, recipient) in items.iter().zip([1u8, 2]) {
        assert_eq!(item.entries.len(), 2);
        assert!(item
            .entries
            .contains(&token_balance_entry(&fixture, OWNER, Some(17))));
        assert!(item.entries.contains(&token_balance_entry(
            &fixture,
            Identifier::new([recipient; 32]),
            None
        )));
    }

    // The same item twice names the same keys twice, and reads the same state twice
    let (twice, _) =
        items_and_owner_balance(&fixture, &batch(vec![fixture.item("transfer", 1); 2]));
    assert_eq!(twice[0].entries, twice[1].entries);
}

#[test]
fn should_read_any_two_items_as_the_reader_of_the_executed_batch_reads_them() {
    let fixture = Fixture::new();
    // Values at some of the keys the items name, so that not every key is read as absent
    for (holder, amount) in [(OWNER, 17), (Identifier::new([1; 32]), 91)] {
        fixture.insert(
            token_balances(&fixture),
            holder.as_bytes(),
            Element::new_sum_item(amount),
        );
    }
    store_created(&fixture, "doc", 1);

    let mut pairs = 0;
    for (index, left) in SHAPES.iter().enumerate() {
        for right in &SHAPES[index..] {
            // A batch takes one shielded bundle
            if left.ends_with("Pool") && right.ends_with("Pool") {
                continue;
            }
            let state_transition = batch(vec![fixture.item(left, 1), fixture.item(right, 2)]);
            let proof = fixture.proof(&state_transition);

            let (items, owner_balance) =
                items_and_owner_balance_in(&fixture, &state_transition, &proof, root_of(&fixture));
            // Neither reader compares a key with what an item writes, so of one proof the
            // two read the same state
            let (_, executed) = read_as_executed(&fixture, &state_transition, &proof)
                .expect("expected the proof of the executed batch to verify");
            assert_eq!(executed.owner_balance(), owner_balance, "{left} {right}");
            let StateTransitionProofResult::VerifiedBatchFinalState(state) = executed.into_result()
            else {
                panic!("expected the keys of a batch");
            };
            assert_eq!(state.items, items, "{left} {right}");
            pairs += 1;
        }
    }
    assert_eq!(pairs, 143);
}

#[test]
fn should_read_an_owner_of_several_items_created_in_their_block_as_having_no_balance() {
    let fixture = Fixture::new();
    let state_transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
        owner_id: Identifier::new([99; 32]),
        transitions: vec![fixture.item("doc", 6), fixture.item("mint", 7)],
        ..Default::default()
    }));
    let proof = fixture.proof(&state_transition);

    // The reader of the executed batch refuses an owner without a balance: a batch that
    // executed was paid for. Before the batch's block its owner may not exist yet
    assert!(read_as_executed(&fixture, &state_transition, &proof).is_err());
    let (items, owner_balance) = items_and_owner_balance(&fixture, &state_transition);

    assert_eq!(owner_balance, None);
    assert_eq!(items.len(), 2);
    assert!(items
        .iter()
        .flat_map(|item| &item.entries)
        .all(|entry| entry.state == EntryState::Absent));
}

#[test]
fn should_refuse_a_proof_of_other_keys_than_the_items_of_a_batch_of_several_items() {
    let fixture = Fixture::new();
    // A value at every key involved: of an empty tree, a proof that one key is absent stands
    // for any other
    for n in [1u8, 2, 3] {
        fixture.insert(
            token_balances(&fixture),
            &[n; 32],
            Element::new_sum_item(90 + i64::from(n)),
        );
    }
    let document = store_created(&fixture, "doc", 9);
    store_created(&fixture, "doc", 10);
    let state_transition = batch(vec![fixture.item("doc", 9), fixture.item("mint", 1)]);

    // Its own proof is read, with the values stored
    let own = fixture.proof(&state_transition);
    let (items, _) =
        items_and_owner_balance_in(&fixture, &state_transition, &own, root_of(&fixture));
    assert_eq!(
        items[0].entries,
        vec![document_entry(&fixture, 9, Some(document))]
    );
    assert_eq!(
        items[1].entries,
        vec![token_balance_entry(
            &fixture,
            Identifier::new([1; 32]),
            Some(91)
        )]
    );

    for (why, proved) in [
        (
            "another document",
            vec![fixture.item("doc", 10), fixture.item("mint", 1)],
        ),
        (
            "another balance",
            vec![fixture.item("doc", 9), fixture.item("mint", 2)],
        ),
        ("the first item alone", vec![fixture.item("doc", 9)]),
        ("the second item alone", vec![fixture.item("mint", 1)]),
        (
            "a key more than the items name",
            vec![
                fixture.item("doc", 9),
                fixture.item("mint", 1),
                fixture.item("mint", 2),
            ],
        ),
    ] {
        let proof = fixture.proof(&batch(proved));
        assert!(
            read(&fixture, &state_transition, &proof).is_err(),
            "a proof of {why} must be refused"
        );
    }

    // A proof of two items is not one of three
    let wider = batch(vec![
        fixture.item("doc", 9),
        fixture.item("mint", 1),
        fixture.item("mint", 2),
    ]);
    assert!(read(&fixture, &wider, &own).is_err());

    // Nor is a proof cut short or carrying a byte more
    assert!(read(&fixture, &state_transition, &own[..own.len() / 2]).is_err());
    let mut longer = own.clone();
    longer.push(0);
    assert!(read(&fixture, &state_transition, &longer).is_err());

    // A proof larger than the producer's version lets a batch's proof be is refused, and not
    // passed over as one that is not read
    let mut small = fixture.version.clone();
    small.system_limits.max_batch_proof_bytes = (own.len() - 1) as u32;
    let error = Drive::verify_state_transition_prior_state_with_proof(
        &state_transition,
        &BlockInfo::default(),
        &own,
        &|_| panic!("unexpected lookup"),
        &small,
        &fixture.version,
    )
    .expect_err("a proof past the byte limit must be refused");
    assert!(
        matches!(error, Error::Proof(ProofError::IncorrectProof(_))),
        "{error}"
    );
}

/// Asserts that nothing is read of a proof said to be of `state_transition` and made by a
/// node at `producer`: the answer comes from the batch and the versions alone, with no
/// contract looked up and the proof not read.
fn assert_not_read(
    state_transition: &StateTransition,
    producer: &PlatformVersion,
    caller: &PlatformVersion,
) {
    assert!(Drive::verify_state_transition_prior_state_with_proof(
        state_transition,
        &BlockInfo::default(),
        &[],
        &|_| panic!("unexpected lookup"),
        producer,
        caller,
    )
    .expect("expected no error")
    .is_none());
}

#[test]
fn should_read_a_batch_of_several_items_only_from_a_producer_that_proves_one() {
    let fixture = Fixture::new();
    let several = batch(vec![fixture.item("doc", 1), fixture.item("mint", 2)]);
    let latest = PlatformVersion::latest();
    let shipped = PlatformVersion::get(15).unwrap();

    // The fixture's version takes ten items per batch and proves them
    assert!(read(&fixture, &several, &fixture.proof(&several))
        .unwrap()
        .is_some());
    assert!(Drive::state_transition_proof_has_fixed_keys(&several, &fixture.version).unwrap());

    // The network's takes one, so its nodes prove no batch of several: the form is one that
    // is read, and nothing is read of a proof said to come from such a node
    assert_eq!(latest.system_limits.max_transitions_in_documents_batch, 1);
    assert!(Drive::state_transition_prior_state_is_readable(&several, latest).unwrap());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&several, latest).unwrap());
    assert_not_read(&several, latest, &fixture.version);

    // Nor of one from a version without the merged prover
    let mut without_merged_prover = fixture.version.clone();
    without_merged_prover
        .drive
        .methods
        .prove
        .prove_batch_state_transition = None;
    assert!(
        !Drive::state_transition_proof_has_fixed_keys(&several, &without_merged_prover).unwrap()
    );
    assert_not_read(&several, &without_merged_prover, &fixture.version);

    // Protocol version 15 proves no state before a block and reads none
    assert!(!Drive::state_transition_prior_state_is_readable(&several, shipped).unwrap());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&several, shipped).unwrap());
    assert_not_read(&several, shipped, &fixture.version);
    assert_not_read(&several, &fixture.version, shipped);

    // More items than the producer's version takes in one batch
    let too_many = batch((1..=11).map(|n| fixture.item("doc", n)).collect());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&too_many, &fixture.version).unwrap());
    assert_not_read(&too_many, &fixture.version, &fixture.version);

    // The older wire form carries one item: no prover proves several in it
    let BatchedTransition::Document(document_transition) = fixture.item("doc", 1) else {
        unreachable!()
    };
    let older = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
        owner_id: OWNER,
        transitions: vec![document_transition; 2],
        ..Default::default()
    }));
    assert!(!Drive::state_transition_prior_state_is_readable(&older, &fixture.version).unwrap());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&older, &fixture.version).unwrap());
    assert_not_read(&older, &fixture.version, &fixture.version);

    // A batch of no item is proved by nobody
    let empty = batch(vec![]);
    assert!(!Drive::state_transition_prior_state_is_readable(&empty, &fixture.version).unwrap());
    assert!(!Drive::state_transition_proof_has_fixed_keys(&empty, &fixture.version).unwrap());
    assert_not_read(&empty, &fixture.version, &fixture.version);
}

#[test]
fn should_refuse_several_items_whose_merged_prover_this_build_does_not_know() {
    let fixture = Fixture::new();
    let several = batch(vec![fixture.item("doc", 1), fixture.item("mint", 2)]);
    let proof = fixture.proof(&several);
    let mut producer = fixture.version.clone();
    producer.drive.methods.prove.prove_batch_state_transition = Some(255);

    let error = Drive::verify_state_transition_prior_state_with_proof(
        &several,
        &BlockInfo::default(),
        &proof,
        &|_| panic!("unexpected lookup"),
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
    // The prover's own declaration refuses it too
    assert!(Drive::state_transition_proof_has_fixed_keys(&several, &producer).is_err());
}

#[test]
fn should_not_read_several_items_the_merged_prover_refuses_to_prove() {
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
    for (why, items) in [
        // Refused from the batch alone, before a contract is looked up
        (
            "two shielded bundles",
            vec![fixture.item("burnPool", 1), fixture.item("mintPool", 2)],
        ),
        // Refused once the contract says what the item's type takes
        (
            "a replace on a type that stores no documents",
            vec![fixture.item("doc", 1), replace],
        ),
    ] {
        let state_transition = batch(items);

        // No node makes a proof of it
        let proved = fixture
            .drive
            .prove_state_transition(&state_transition, None, &fixture.version)
            .expect("expected the prover to answer");
        assert!(!proved.is_valid(), "{why}");

        // So a proof said to be of it is not read: the answer comes without reading it
        assert!(
            read(&fixture, &state_transition, &[])
                .expect("expected no error")
                .is_none(),
            "{why}"
        );
    }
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
