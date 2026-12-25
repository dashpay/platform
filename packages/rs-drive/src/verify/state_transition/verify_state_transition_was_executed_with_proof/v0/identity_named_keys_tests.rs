//! The proof of a state transition that creates, updates or tops up an identity, from a prover
//! that names the keys it proves (generation 2 of `prove_state_transition`).

use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::shielded::SerializedAction;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

/// A drive that holds `identity`, with the identity.
fn drive_with_identity(key_count: KeyID, seed: u64) -> (Drive, Identity) {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let identity = Identity::random_identity(key_count, Some(seed), platform_version)
        .expect("expected an identity");
    drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected to store the identity");
    (drive, identity)
}

fn keys_in_creation(keys: &BTreeMap<KeyID, IdentityPublicKey>) -> Vec<IdentityPublicKeyInCreation> {
    keys.values().map(Into::into).collect()
}

fn create_of(identity: &Identity, keys: Vec<IdentityPublicKeyInCreation>) -> StateTransition {
    StateTransition::IdentityCreate(IdentityCreateTransition::V0(IdentityCreateTransitionV0 {
        identity_id: identity.id(),
        public_keys: keys,
        ..Default::default()
    }))
}

/// The proof a node makes of `state_transition` at `platform_version`.
fn proof_of(
    drive: &Drive,
    state_transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Vec<u8> {
    let result = drive
        .prove_state_transition(state_transition, None, platform_version)
        .expect("expected the prover to answer");
    assert!(result.is_valid(), "{:?}", result.errors);
    result.into_data().expect("expected a proof")
}

fn verify_outcome(
    state_transition: &StateTransition,
    proof: &[u8],
    producer: &PlatformVersion,
) -> Result<StateTransitionProofOutcome, Error> {
    Drive::verify_state_transition_was_executed_with_proof_for_query_version(
        state_transition,
        &BlockInfo::default(),
        proof,
        &|_| Ok(None),
        producer,
        PlatformVersion::latest(),
    )
    .map(|(_, outcome)| outcome)
}

fn verify(
    state_transition: &StateTransition,
    proof: &[u8],
    producer: &PlatformVersion,
) -> Result<StateTransitionProofResult, Error> {
    verify_outcome(state_transition, proof, producer).map(StateTransitionProofOutcome::into_result)
}

/// A create's proof holds the keys the create names, with the identity's balance and revision,
/// and is returned as those, not as a whole identity: the proof says nothing of a key added
/// since.
#[test]
fn should_prove_a_created_identity_as_the_keys_its_create_names() {
    let platform_version = PlatformVersion::latest();
    let (drive, identity) = drive_with_identity(3, 21);
    let create = create_of(&identity, keys_in_creation(identity.public_keys()));
    let proof = proof_of(&drive, &create, platform_version);

    let result = verify(&create, &proof, platform_version).expect("expected the proof to verify");

    let StateTransitionProofResult::VerifiedCreatedIdentity(proved) = result else {
        panic!("expected the created identity's keys, got {result}");
    };
    assert_eq!(proved.id, identity.id());
    assert_eq!(&proved.loaded_public_keys, identity.public_keys());
    assert_eq!(proved.balance, Some(identity.balance()));
    assert_eq!(proved.revision, Some(identity.revision()));
    assert!(proved.not_found_public_keys.is_empty());

    // A producer that proves every key returns the whole identity
    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    let whole = verify(&create, &proof_of(&drive, &create, before), before)
        .expect("expected the older proof to verify");
    let StateTransitionProofResult::VerifiedIdentity(proved) = whole else {
        panic!("expected the whole identity, got {whole}");
    };
    assert_eq!(proved, identity);
}

/// A create of the same identity that names fewer keys than the one that executed verifies
/// against the proof made for it, so the proof of the keys a create names does not show that
/// this create executed: it is the affected state, and only the receipt of the transaction's
/// inclusion proves the execution. A proof of every key, from an older producer, refuses the
/// other create and proves the execution of the one that matches it.
#[test]
fn should_not_claim_a_create_executed_from_the_proof_of_the_keys_it_names() {
    let platform_version = PlatformVersion::latest();
    let (drive, identity) = drive_with_identity(3, 30);
    let executed = create_of(&identity, keys_in_creation(identity.public_keys()));
    let mut two_keys = identity.public_keys().clone();
    two_keys.remove(&2);
    let other = create_of(&identity, keys_in_creation(&two_keys));

    for create in [&executed, &other] {
        let outcome = verify_outcome(
            create,
            &proof_of(&drive, create, platform_version),
            platform_version,
        )
        .expect("expected the proof of the named keys to verify");
        assert!(
            !outcome.is_execution_proved(),
            "the proof of the keys a create names is the affected state: {outcome:?}"
        );
    }

    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    let outcome = verify_outcome(&executed, &proof_of(&drive, &executed, before), before)
        .expect("expected the proof of every key to verify");
    assert!(outcome.is_execution_proved(), "{outcome:?}");
    verify_outcome(&other, &proof_of(&drive, &other, before), before)
        .expect_err("a proof of every key shows the key the other create does not name");
}

#[test]
fn should_refuse_a_created_identity_whose_key_differs_from_the_one_its_create_names() {
    let platform_version = PlatformVersion::latest();
    let (drive, identity) = drive_with_identity(3, 22);
    // The same key ids, with the key data of another identity
    let other = Identity::random_identity(3, Some(23), platform_version).unwrap();
    let create = create_of(&identity, keys_in_creation(other.public_keys()));
    let proof = proof_of(&drive, &create, platform_version);

    let error = verify(&create, &proof, platform_version).expect_err("other keys must be refused");

    assert!(
        matches!(error, Error::Proof(ProofError::IncorrectProof(_))),
        "{error}"
    );
}

#[test]
fn should_refuse_a_create_that_names_a_key_the_identity_does_not_hold() {
    let platform_version = PlatformVersion::latest();
    let (drive, identity) = drive_with_identity(2, 24);
    let other = Identity::random_identity(3, Some(25), platform_version).unwrap();
    // Key 2 is not among the identity's
    let mut keys = keys_in_creation(identity.public_keys());
    keys.push(other.public_keys().get(&2).expect("expected key 2").into());
    let create = create_of(&identity, keys);
    let proof = proof_of(&drive, &create, platform_version);

    verify(&create, &proof, platform_version).expect_err("a missing key must be refused");
}

#[test]
fn should_prove_the_keys_a_create_names_and_say_nothing_of_the_others() {
    // The proof holds the keys the transition names. It does not show that the identity holds
    // no other key: a create that names two of an identity's three keys verifies, and returns
    // those two. A proof of every key, as a producer before protocol version 16 makes it,
    // refuses it.
    let platform_version = PlatformVersion::latest();
    let (drive, identity) = drive_with_identity(3, 26);
    let mut two_keys = identity.public_keys().clone();
    two_keys.remove(&2);
    let create = create_of(&identity, keys_in_creation(&two_keys));

    let proof = proof_of(&drive, &create, platform_version);
    let result = verify(&create, &proof, platform_version).expect("expected the proof to verify");
    let StateTransitionProofResult::VerifiedCreatedIdentity(proved) = result else {
        panic!("expected the created identity's keys, got {result}");
    };
    assert_eq!(proved.loaded_public_keys, two_keys);

    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    let proof_of_every_key = proof_of(&drive, &create, before);
    let error = verify(&create, &proof_of_every_key, before)
        .expect_err("a proof of every key shows the third one");
    assert!(
        matches!(error, Error::Proof(ProofError::IncorrectProof(_))),
        "{error}"
    );
}

#[test]
fn should_prove_an_identity_update_as_the_keys_it_names() {
    let platform_version = PlatformVersion::latest();
    let (drive, identity) = drive_with_identity(5, 27);
    // An update that added key 4, proved once the identity holds it
    let added = identity.public_keys().get(&4).expect("expected key 4");
    let update =
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: identity.revision(),
            add_public_keys: vec![added.into()],
            ..Default::default()
        }));
    let proof = proof_of(&drive, &update, platform_version);

    let (_, outcome) = Drive::verify_state_transition_was_executed_with_proof(
        &update,
        &BlockInfo::default(),
        &proof,
        &|_| Ok(None),
        platform_version,
    )
    .expect("expected the proof to verify");

    // The owner's balance is carried beside the keys, as before
    assert_eq!(outcome.owner_balance(), Some(identity.balance()));
    let StateTransitionProofResult::VerifiedPartialIdentity(proved) = outcome.into_result() else {
        panic!("expected a partial identity");
    };
    assert_eq!(proved.id, identity.id());
    assert_eq!(proved.revision, Some(identity.revision()));
    // The key the update names, and none of the four others
    assert_eq!(
        proved.loaded_public_keys,
        BTreeMap::from([(4, added.clone())])
    );

    // The proof does not grow with the identity: a proof of every key is larger
    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    assert!(proof.len() < proof_of(&drive, &update, before).len());
}

#[test]
fn should_still_read_a_proof_of_every_key_from_an_older_producer() {
    let (drive, identity) = drive_with_identity(5, 28);
    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    let update =
        StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: identity.revision(),
            ..Default::default()
        }));
    let proof = proof_of(&drive, &update, before);

    let result = verify(&update, &proof, before).expect("expected the proof to verify");

    let StateTransitionProofResult::VerifiedPartialIdentity(proved) = result else {
        panic!("expected a partial identity");
    };
    assert_eq!(&proved.loaded_public_keys, identity.public_keys());
}

#[test]
fn should_prove_a_top_up_from_the_shielded_pool_as_the_balance_and_the_revision() {
    let platform_version = PlatformVersion::latest();
    let (drive, identity) = drive_with_identity(3, 29);
    let nullifier = [9; 32];
    let operations = drive
        .insert_nullifiers(&[nullifier], platform_version)
        .expect("expected the nullifier operations");
    drive
        .apply_batch_low_level_drive_operations(
            None,
            None,
            operations,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("expected to store the nullifier");
    let top_up = StateTransition::IdentityTopUpFromShieldedPool(
        IdentityTopUpFromShieldedPoolTransition::V0(IdentityTopUpFromShieldedPoolTransitionV0 {
            identity_id: identity.id(),
            actions: vec![SerializedAction {
                nullifier,
                rk: [0; 32],
                cmx: [0; 32],
                encrypted_note: vec![],
                cv_net: [0; 32],
                spend_auth_sig: [0; 64],
            }],
            top_up_amount: 1,
            anchor: [0; 32],
            proof: vec![],
            binding_signature: [0; 64],
        }),
    );
    let proof = proof_of(&drive, &top_up, platform_version);

    let result = verify(&top_up, &proof, platform_version).expect("expected the proof to verify");

    let StateTransitionProofResult::VerifiedPartialIdentityWithShieldedNullifiers(
        proved,
        nullifiers,
    ) = result
    else {
        panic!("expected a partial identity with nullifiers, got {result}");
    };
    assert_eq!(proved.id, identity.id());
    assert_eq!(proved.balance, Some(identity.balance()));
    assert_eq!(proved.revision, Some(identity.revision()));
    assert!(proved.loaded_public_keys.is_empty());
    assert_eq!(nullifiers, vec![(nullifier.to_vec(), true)]);

    // An older producer proves the whole identity, and is still read as it
    let before = PlatformVersion::get(15).expect("expected protocol version 15");
    let whole = verify(&top_up, &proof_of(&drive, &top_up, before), before)
        .expect("expected the older proof to verify");
    let StateTransitionProofResult::VerifiedIdentityWithShieldedNullifiers(proved, _) = whole
    else {
        panic!("expected the whole identity, got {whole}");
    };
    assert_eq!(proved, identity);
}
