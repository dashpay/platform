//! Generation 1 of the processing held to generation 0's results for the transitions that carry
//! a shielded bundle of their own, whose bundle witness the authorization step verifies: the
//! same transitions, from the same state, checked and processed at protocol version 16 and at
//! the mock, with the same answers, fees and state roots; execution without the witness charges
//! and writes the same; and a bundle witness authorizes only the transition it belongs to.

use super::execute_state_transition;
use super::tests::archive_settlement::exact_amount;
use super::tests::{asset_lock, platform, sender, signed_with, state_at, Sender, Twins};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::validation::state_transition::authorization::tests::WitnessOmitted;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    create_dummy_serialized_action, create_output_address_for, insert_anchor_into_state,
    insert_dummy_encrypted_notes, set_pool_total_balance, setup_address_with_balance,
    test_orchard_recipient, TestAddressSigner, TestOrchardProver,
};
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, OrchardAddress,
    PlatformAddress,
};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::serialization::Signable;
use dpp::shielded::builder::{
    build_identity_create_from_shielded_pool_transition, build_shield_from_asset_lock_transition,
    build_shield_from_identity_transition, build_shield_transition,
    build_shielded_transfer_transition, build_unshield_transition, SpendableNote,
};
use dpp::shielded::{
    compute_private_document_create_from_shielded_pool_fee, compute_shielded_identity_top_up_fee,
    compute_shielded_withdrawal_fee, compute_token_purchase_from_shielded_pool_fee,
    compute_token_shielded_transfer_with_shielded_fee_fee,
    compute_token_unshield_with_shielded_fee_fee, SerializedAction,
};
use dpp::state_transition::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::{
    PrivateDocumentCreateFromShieldedPoolTransitionV1, PrivateDocumentEntriesTarget,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
use dpp::state_transition::shielded_withdrawal_transition::ShieldedWithdrawalTransition;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::v0::TokenPurchaseFromShieldedPoolTransitionV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::v0::TokenShieldedTransferWithShieldedFeeTransitionV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use grovedb_commitment_tree::{
    Anchor, ClientMemoryCommitmentTree, ExtractedNoteCommitment, FullViewingKey, Note, NoteValue,
    Position, RandomSeed, Retention, Rho, Scope, SpendAuthorizingKey, SpendingKey,
};
use platform_version::version::mocks::v7_test::{TEST_PLATFORM_V7, TEST_PROTOCOL_VERSION_7};
use rand::rngs::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;

/// The amount every shield in these tests puts into the pool
const SHIELD_AMOUNT: u64 = 5_000;

/// The value of each note the spends in these tests spend
const NOTE_VALUE: u64 = 20_000_000_000;

/// The byte of a proof these tests change to make a bundle that does not verify
const CHANGED_PROOF_BYTE: usize = 100;

/// `transition` with one byte of the proof of its shielded bundle changed
fn with_changed_proof(mut transition: StateTransition) -> StateTransition {
    let proof = match &mut transition {
        StateTransition::Shield(ShieldTransition::V0(v0)) => &mut v0.proof,
        StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(v0)) => &mut v0.proof,
        StateTransition::Unshield(UnshieldTransition::V0(v0)) => &mut v0.proof,
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(v1)) => {
            &mut v1.proof
        }
        StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(v0)) => &mut v0.proof,
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(v0),
        ) => &mut v0.proof,
        _ => panic!("a transition these tests do not change"),
    };
    proof[CHANGED_PROOF_BYTE] ^= 0x01;
    transition
}

/// `transition` with one byte of its signature changed
fn with_changed_signature(mut transition: StateTransition) -> StateTransition {
    let mut signature = transition
        .signature()
        .expect("expected a signature")
        .to_vec();
    signature[10] ^= 0x01;
    transition.set_signature(BinaryData::new(signature));
    transition
}

/// `transition`, a transition funded by an asset lock, signed again with the asset lock's
/// one-time key over its signable bytes
fn signed_with_one_time_key(
    mut transition: StateTransition,
    private_key: &[u8],
) -> StateTransition {
    let signable_bytes = transition
        .signable_bytes()
        .expect("expected signable bytes");
    let signature =
        dpp::dashcore::signer::sign(&signable_bytes, private_key).expect("expected to sign");
    transition.set_signature(BinaryData::new(signature.to_vec()));
    transition
}

/// `shield` with its address witnesses made again over its signable bytes
async fn with_address_witnesses_signed_again(
    mut shield: StateTransition,
    signer: &TestAddressSigner,
) -> StateTransition {
    let signable_bytes = shield.signable_bytes().expect("expected signable bytes");
    let StateTransition::Shield(ShieldTransition::V0(v0)) = &mut shield else {
        panic!("expected a shield");
    };
    let mut witnesses: Vec<AddressWitness> = vec![];
    for address in v0.inputs.keys() {
        witnesses.push(
            signer
                .sign_create_witness(address, &signable_bytes)
                .await
                .expect("expected a witness"),
        );
    }
    v0.input_witnesses = witnesses;
    shield
}

/// A shield of `SHIELD_AMOUNT` from `address`, spending its balance with `nonce`
async fn shield_from(
    signer: &TestAddressSigner,
    address: PlatformAddress,
    nonce: u32,
) -> StateTransition {
    let mut inputs = BTreeMap::new();
    inputs.insert(address, (nonce, dash_to_credits!(0.1)));
    build_shield_transition(
        &test_orchard_recipient(),
        SHIELD_AMOUNT,
        inputs,
        AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]),
        signer,
        0,
        &TestOrchardProver,
        [0; 36],
        None,
        PlatformVersion::latest(),
    )
    .await
    .expect("expected a shield")
}

/// A shield from asset lock of `SHIELD_AMOUNT`, funded by the asset lock of `seed`, whose
/// surplus goes to an address; and the asset lock's one-time key
pub(super) fn shield_from_asset_lock(seed: u64) -> (StateTransition, Vec<u8>) {
    let platform_version = PlatformVersion::latest();
    let (proof, private_key) = asset_lock(seed);
    let transition = build_shield_from_asset_lock_transition(
        &test_orchard_recipient(),
        SHIELD_AMOUNT,
        proof,
        &private_key,
        &TestOrchardProver,
        [0; 36],
        None,
        Some(create_output_address_for(seed as u8, platform_version)),
        0,
        platform_version,
    )
    .expect("expected a shield from asset lock");
    (transition, private_key)
}

/// The shields from addresses and from asset locks: a valid one of each; a shield whose bundle
/// does not verify under address witnesses made over it, refused without a fee; a shield whose
/// address witness does not verify; a shield from asset lock signed with another key than its
/// asset lock's, refused without a fee; and a shield from asset lock whose bundle does not verify
/// under a valid asset lock signature, which consumes the asset lock with the penalty. In the
/// next block the asset lock that paid the penalty records the transition, which is refused when
/// it comes again, and the valid shield from asset lock is refused for its consumed asset lock.
/// Alike under both generations.
#[tokio::test]
async fn should_process_shields_and_shields_from_asset_locks_alike_under_both_generations() {
    let mut twins = Twins::new();
    let mut signer = TestAddressSigner::new();
    let address = signer.add_p2pkh([31; 32]);
    twins.setup(|platform| {
        setup_address_with_balance(platform, address, 0, dash_to_credits!(1.0));
    });

    let shield = shield_from(&signer, address, 1).await;
    let unprovable_shield =
        with_address_witnesses_signed_again(with_changed_proof(shield.clone()), &signer).await;
    let mut shield_with_changed_witness = shield.clone();
    if let StateTransition::Shield(ShieldTransition::V0(v0)) = &mut shield_with_changed_witness {
        let AddressWitness::P2pkh { signature } = &mut v0.input_witnesses[0] else {
            panic!("expected a P2PKH witness");
        };
        let mut bytes = signature.to_vec();
        bytes[10] ^= 0x01;
        *signature = BinaryData::new(bytes);
    }
    let (from_asset_lock, _) = shield_from_asset_lock(3_100);
    let (other_from_asset_lock, other_key) = shield_from_asset_lock(3_200);
    let unprovable_from_asset_lock =
        signed_with_one_time_key(with_changed_proof(other_from_asset_lock), &other_key);
    let (from_asset_lock_signed_with_another_key, _) = shield_from_asset_lock(3_300);
    let from_asset_lock_signed_with_another_key = super::tests::signed_with_another_one_time_key(
        from_asset_lock_signed_with_another_key,
        3_301,
    );

    let results = twins.process(&[
        unprovable_shield,
        shield_with_changed_witness,
        shield,
        from_asset_lock.clone(),
        from_asset_lock_signed_with_another_key,
        unprovable_from_asset_lock.clone(),
    ]);
    assert_matches!(
        results[0],
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
            StateError::InvalidShieldedProofError(_)
        ))
    );
    assert_matches!(
        results[1],
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::SignatureError(_))
    );
    for valid in [2, 3] {
        assert_matches!(
            results[valid],
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }
    assert_matches!(
        results[4],
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::SignatureError(
            SignatureError::BasicECDSAError(_)
        ))
    );
    assert_matches!(
        results[5],
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
            ..
        }
    );

    let results = twins.process(&[unprovable_from_asset_lock, from_asset_lock]);
    for refused in results {
        assert_matches!(
            refused,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(_))
        );
    }
}

/// A spending key, notes of `NOTE_VALUE` it can spend, committed in one client tree, and the
/// tree's anchor.
pub(in crate::execution::validation::state_transition) struct Notes {
    pub(in crate::execution::validation::state_transition) full_viewing_key: FullViewingKey,
    pub(in crate::execution::validation::state_transition) spend_authorizing_key:
        SpendAuthorizingKey,
    notes: Vec<SpendableNote>,
    pub(in crate::execution::validation::state_transition) anchor: Anchor,
}

pub(in crate::execution::validation::state_transition) fn notes(count: u8) -> Notes {
    notes_of_value(count, NOTE_VALUE)
}

pub(super) fn notes_of_value(count: u8, value: u64) -> Notes {
    let spending_key = SpendingKey::from_bytes([7; 32]).expect("expected a spending key");
    let full_viewing_key = FullViewingKey::from(&spending_key);
    let recipient = full_viewing_key.address_at(0u32, Scope::External);
    let notes: Vec<Note> = (0..count)
        .map(|index| {
            let mut rho_bytes = [0; 32];
            rho_bytes[0] = index + 1;
            let rho = Rho::from_bytes(&rho_bytes).expect("expected a rho");
            let random_seed =
                RandomSeed::from_bytes([42; 32], &rho).expect("expected a random seed");
            Note::from_parts(recipient, NoteValue::from_raw(value), rho, random_seed)
                .expect("expected a note")
        })
        .collect();
    let mut tree = ClientMemoryCommitmentTree::new(100);
    for note in &notes {
        tree.append(
            ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
            Retention::Marked,
        )
        .expect("expected to append the note");
    }
    tree.checkpoint(0u32).expect("expected a checkpoint");
    let anchor = tree.anchor().expect("expected the anchor");
    let notes = notes
        .into_iter()
        .enumerate()
        .map(|(position, note)| SpendableNote {
            note,
            merkle_path: tree
                .witness(Position::from(position as u64), 0)
                .expect("expected a witness")
                .expect("expected a merkle path"),
        })
        .collect();
    Notes {
        full_viewing_key,
        spend_authorizing_key: SpendAuthorizingKey::from(&spending_key),
        notes,
        anchor,
    }
}

impl Notes {
    /// Records the anchor of the notes, enough notes in the pool for a spend, and a pool total
    /// that covers every note
    pub(in crate::execution::validation::state_transition) fn record_in(
        &self,
        platform: &TempPlatform<MockCoreRPCLike>,
    ) {
        insert_dummy_encrypted_notes(platform, 250);
        insert_anchor_into_state(platform, &self.anchor.to_bytes());
        set_pool_total_balance(platform, NOTE_VALUE * self.notes.len() as u64);
    }

    pub(in crate::execution::validation::state_transition) fn change_address(
        &self,
    ) -> OrchardAddress {
        OrchardAddress::from_raw_bytes(
            &self
                .full_viewing_key
                .address_at(1u32, Scope::Internal)
                .to_raw_address_bytes(),
        )
        .expect("expected an Orchard address")
    }

    /// The note at `note`, to spend
    pub(in crate::execution::validation::state_transition) fn note(
        &self,
        note: usize,
    ) -> SpendableNote {
        SpendableNote {
            note: self.notes[note].note,
            merkle_path: self.notes[note].merkle_path.clone(),
        }
    }

    pub(super) fn transfer(&self, note: usize) -> StateTransition {
        self.transfer_at(note, PlatformVersion::latest())
    }

    pub(super) fn transfer_at(&self, note: usize, version: &PlatformVersion) -> StateTransition {
        build_shielded_transfer_transition(
            vec![self.note(note)],
            &test_orchard_recipient(),
            1_000_000,
            &self.change_address(),
            &self.full_viewing_key,
            &self.spend_authorizing_key,
            self.anchor,
            &TestOrchardProver,
            [0; 36],
            version,
        )
        .expect("expected a shielded transfer")
        .0
    }

    fn unshield(&self, note: usize, output_address: PlatformAddress) -> StateTransition {
        build_unshield_transition(
            vec![self.note(note)],
            output_address,
            1_000_000_000,
            &self.change_address(),
            &self.full_viewing_key,
            &self.spend_authorizing_key,
            self.anchor,
            &TestOrchardProver,
            [0; 36],
            PlatformVersion::latest(),
        )
        .expect("expected an unshield")
        .0
    }

    pub(super) async fn identity_create(&self, note: usize, seed: u64) -> StateTransition {
        self.identity_create_with_its_keys(note, seed).await.0
    }

    /// An identity create from the shielded pool spending `note`, with a composite master key
    /// and an ML-DSA-65 key whose proofs of possession it carries; and the keys with their signer
    async fn identity_create_with_its_keys(
        &self,
        note: usize,
        seed: u64,
    ) -> (StateTransition, Vec<IdentityPublicKey>, SimpleSigner) {
        self.create_with_inputs(note..note + 1, seed, PlatformVersion::latest())
            .await
    }

    pub(super) async fn create_with_inputs(
        &self,
        inputs: std::ops::Range<usize>,
        seed: u64,
        platform_version: &PlatformVersion,
    ) -> (StateTransition, Vec<IdentityPublicKey>, SimpleSigner) {
        let denomination = platform_version
            .drive_abci
            .validation_and_processing
            .event_constants
            .shielded_identity_create_denominations
            .iter()
            .copied()
            .filter(|denomination| *denomination < NOTE_VALUE)
            .max()
            .expect("expected a denomination a note covers");
        let mut rng = StdRng::seed_from_u64(seed);
        let mut signer = SimpleSigner::default();
        let mut public_keys = vec![];
        let mut keys = vec![];
        for (id, security_level, key_type) in [
            (0, SecurityLevel::MASTER, KeyType::ML_DSA_65_ECDSA_P384),
            (1, SecurityLevel::CRITICAL, KeyType::ML_DSA_65),
        ] {
            let (key, private_key) = IdentityPublicKey::random_key_with_private_key_bytes(
                id,
                &mut rng,
                Purpose::AUTHENTICATION,
                security_level,
                key_type,
                None,
                platform_version,
            )
            .expect("expected a key");
            signer.add_identity_public_key(key.clone(), private_key);
            let in_creation: IdentityPublicKeyInCreation = key.clone().into();
            keys.push(key.clone());
            public_keys.push((key, in_creation));
        }
        let fallback_address = create_output_address_for(seed as u8, platform_version);
        let built = build_identity_create_from_shielded_pool_transition(
            public_keys,
            denomination,
            fallback_address,
            inputs.map(|i| self.note(i)).collect(),
            &self.change_address(),
            &self.full_viewing_key,
            &self.spend_authorizing_key,
            self.anchor,
            &TestOrchardProver,
            &signer,
            [0; 36],
            platform_version,
        )
        .await
        .expect("expected an identity create from the shielded pool");
        let transition = IdentityCreateFromShieldedPoolTransition::V0(
            IdentityCreateFromShieldedPoolTransitionV0 {
                public_keys: built.public_keys,
                denomination,
                actions: built.bundle.actions,
                anchor: built.bundle.anchor,
                proof: built.bundle.proof,
                binding_signature: built.bundle.binding_signature,
                send_to_address_on_creation_failure: fallback_address,
                identity_id: built.identity_id,
            },
        )
        .into();
        (transition, keys, signer)
    }
}

/// `identity_create` with the proofs of possession of its keys made again over its signable
/// bytes
async fn with_proofs_of_possession_signed_again(
    mut identity_create: StateTransition,
    keys: &[IdentityPublicKey],
    signer: &SimpleSigner,
) -> StateTransition {
    let signable_bytes = identity_create
        .signable_bytes()
        .expect("expected signable bytes");
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(v0),
    ) = &mut identity_create
    else {
        panic!("expected an identity create from the shielded pool");
    };
    for (key_in_creation, key) in v0.public_keys.iter_mut().zip(keys) {
        key_in_creation.set_signature(
            signer
                .sign(key, &signable_bytes)
                .await
                .expect("expected a proof of possession"),
        );
    }
    identity_create
}

/// `identity_create` with one byte of the proof of possession of its first key changed
fn with_changed_proof_of_possession(mut identity_create: StateTransition) -> StateTransition {
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(v0),
    ) = &mut identity_create
    else {
        panic!("expected an identity create from the shielded pool");
    };
    let key = &mut v0.public_keys[0];
    let mut proof = key.signature().to_vec();
    proof[10] ^= 0x01;
    key.set_signature(BinaryData::new(proof));
    identity_create
}

/// The spends from the shielded pool: a shielded transfer, an unshield and an identity create
/// from the shielded pool, each valid, and each with one byte of its proof changed, which is
/// refused without a fee (the identity create with its proofs of possession made again over the
/// changed proof, since they sign it); an identity create whose proofs of possession do not
/// verify, for its changed proof or for a changed proof of possession, refused without a fee
/// before its bundle is verified. In the next block the valid spends come again and are refused for their spent
/// nullifiers. Alike under both generations.
#[tokio::test]
async fn should_process_spends_from_the_shielded_pool_alike_under_both_generations() {
    let platform_version = PlatformVersion::latest();
    let mut twins = Twins::new();
    let notes = notes(3);
    twins.setup(|platform| notes.record_in(platform));

    let transfer = notes.transfer(0);
    let unshield = notes.unshield(1, create_output_address_for(41, platform_version));
    let (identity_create, keys, signer) = notes.identity_create_with_its_keys(2, 4_200).await;
    let unprovable_identity_create = with_proofs_of_possession_signed_again(
        with_changed_proof(identity_create.clone()),
        &keys,
        &signer,
    )
    .await;

    let results = twins.process(&[
        with_changed_proof(transfer.clone()),
        with_changed_proof(unshield.clone()),
        unprovable_identity_create,
        with_changed_proof(identity_create.clone()),
        with_changed_proof_of_possession(identity_create.clone()),
        transfer.clone(),
        unshield.clone(),
        identity_create.clone(),
    ]);
    for unprovable in &results[0..3] {
        assert_matches!(
            unprovable,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            ))
        );
    }
    for proof_of_possession_refused in &results[3..5] {
        assert_matches!(
            proof_of_possession_refused,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::SignatureError(
                SignatureError::BasicMLDSAECDSAP384Error(_)
            ))
        );
    }
    for valid in &results[5..8] {
        assert_matches!(
            valid,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    let results = twins.process(&[transfer, unshield, identity_create]);
    for refused in results {
        assert_matches!(
            refused,
            StateTransitionExecutionResult::UnpaidConsensusError(_)
        );
    }
}

/// A shield from identity of `SHIELD_AMOUNT` with `nonce`, signed with the transfer key
async fn shield_from_identity(sender: &Sender, nonce: u64) -> StateTransition {
    build_shield_from_identity_transition(
        &sender.identity,
        &test_orchard_recipient(),
        SHIELD_AMOUNT,
        nonce,
        &sender.signer,
        Some(&sender.transfer_key),
        0,
        &TestOrchardProver,
        [0; 36],
        None,
        PlatformVersion::latest(),
    )
    .await
    .expect("expected a shield from identity")
}

/// A shield from identity whose bundle does not verify under a valid identity signature bumps the
/// nonce and pays the penalty; one that reveals the nullifiers of a shield already executed bumps
/// the nonce and pays for the reads, before its bundle is verified. Alike under both generations.
#[tokio::test]
async fn should_process_paid_failures_of_shields_from_identities_alike_under_both_generations() {
    let mut twins = Twins::new();
    let sender = twins.setup(|platform| sender(platform, 930, dash_to_credits!(5.0)));
    let shield = shield_from_identity(&sender, 1).await;
    let unprovable = signed_with(
        with_changed_proof(shield_from_identity(&sender, 2).await),
        &sender.signer,
        &sender.transfer_key,
    )
    .await;
    let mut repeating_nullifiers = shield.clone();
    if let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(v0)) =
        &mut repeating_nullifiers
    {
        v0.nonce = 3;
    }
    let repeating_nullifiers =
        signed_with(repeating_nullifiers, &sender.signer, &sender.transfer_key).await;

    let results = twins.process(&[shield, unprovable]);
    assert_matches!(
        results[0],
        StateTransitionExecutionResult::SuccessfulExecution { .. }
    );
    assert_matches!(
        results[1],
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
            ..
        }
    );
    let results = twins.process(&[repeating_nullifiers]);
    assert_matches!(
        results[0],
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::NullifierAlreadySpentError(_)),
            ..
        }
    );
}

/// The errors and a description of the event of executing `input` with `authorization` at the
/// mock, against the state of `platform`
pub(in crate::execution::validation::state_transition) fn execute(
    platform: &TempPlatform<MockCoreRPCLike>,
    input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
) -> (Vec<ConsensusError>, Option<String>) {
    let state = state_at(platform, TEST_PROTOCOL_VERSION_7);
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let result = execute_state_transition(
        &platform_ref,
        &BlockInfo::default(),
        input,
        authorization,
        None,
        &TEST_PLATFORM_V7,
    )
    .expect("expected the transition to be executed");
    (result.errors.clone(), result.data.as_ref().map(describe))
}

/// What an execution event charges, credits and writes
fn describe(event: &ExecutionEvent) -> String {
    match event {
        ExecutionEvent::Paid {
            identity,
            removed_balance,
            added_to_balance_outputs,
            operations,
            execution_operations,
            additional_fixed_fee_cost,
            user_fee_increase,
            ..
        } => format!(
            "{identity:?} {removed_balance:?} {added_to_balance_outputs:?} {operations:?} \
             {execution_operations:?} {additional_fixed_fee_cost:?} {user_fee_increase:?}"
        ),
        ExecutionEvent::PaidFromAddressInputs {
            input_current_balances,
            added_to_balance_outputs,
            fee_strategy,
            operations,
            execution_operations,
            additional_fixed_fee_cost,
            user_fee_increase,
            ..
        } => format!(
            "{input_current_balances:?} {added_to_balance_outputs:?} {fee_strategy:?} \
             {operations:?} {execution_operations:?} {additional_fixed_fee_cost:?} \
             {user_fee_increase:?}"
        ),
        ExecutionEvent::PaidFromShieldedPool {
            operations,
            fees_to_add_to_pool,
            added_to_balance_outputs,
            chargeable_failure,
            ..
        } => format!(
            "{operations:?} {fees_to_add_to_pool:?} {added_to_balance_outputs:?} \
             {chargeable_failure:?}"
        ),
        ExecutionEvent::PaidFromAssetLockToPool {
            fees_to_add_to_pool,
            added_to_balance_outputs,
            operations,
            execution_operations,
            ..
        } => format!(
            "{fees_to_add_to_pool:?} {added_to_balance_outputs:?} {operations:?} \
             {execution_operations:?}"
        ),
        ExecutionEvent::PaidFromShieldedPoolToNewIdentity {
            identity,
            operations,
            execution_operations,
            denomination,
            additional_fixed_fee_cost,
            ..
        } => format!(
            "{identity:?} {operations:?} {execution_operations:?} {denomination:?} \
             {additional_fixed_fee_cost:?}"
        ),
        ExecutionEvent::PaidFromAssetLockWithoutIdentity {
            processing_fees,
            operations,
            ..
        } => format!("{processing_fees:?} {operations:?}"),
        _ => panic!("an execution event these tests do not make"),
    }
}

/// Execution of the execution input of each kind with a shielded bundle charges, credits and
/// writes the same with the transition as its authorization and with an authorization that
/// verifies nothing, as a node that executes a block without the witnesses does: a shield, a
/// shield from asset lock, a shield from identity, a shielded transfer, an unshield and an
/// identity create from the shielded pool.
#[tokio::test]
async fn should_execute_shielded_transitions_alike_without_the_witness() {
    let platform_version = PlatformVersion::latest();
    let mut platform = platform();
    let mut signer = TestAddressSigner::new();
    let address = signer.add_p2pkh([32; 32]);
    setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));
    let notes = notes(3);
    notes.record_in(&platform);
    let sender = sender(&mut platform, 940, dash_to_credits!(5.0));

    let transitions = [
        shield_from(&signer, address, 1).await,
        shield_from_asset_lock(3_400).0,
        shield_from_identity(&sender, 1).await,
        notes.transfer(0),
        notes.unshield(1, create_output_address_for(42, platform_version)),
        notes.identity_create(2, 4_300).await,
    ];
    for transition in transitions {
        let input = ExecutionInput::from_legacy_form(
            &transition,
            transition.serialize_to_bytes().unwrap().len() as u64,
            &TEST_PLATFORM_V7,
        )
        .expect("expected the execution input");
        let with_witness = execute(&platform, &input, &transition);
        let without_witness = execute(&platform, &input, &WitnessOmitted);
        assert!(
            with_witness.0.is_empty(),
            "{}: {:?}",
            transition.name(),
            with_witness.0
        );
        assert!(with_witness.1.is_some(), "{}", transition.name());
        assert_eq!(without_witness, with_witness, "{}", transition.name());
    }
}

/// Execution binds the bundle witness to the transition it executes: the witness of another
/// transition of the same kind and shape, valid for that transition, is refused without a fee,
/// and the transition's own witness authorizes it. A shield from asset lock and a shield from
/// identity are refused already for their asset lock or identity signature, made over the bytes
/// that hold the other witness.
#[tokio::test]
async fn should_refuse_a_bundle_witness_of_another_transition() {
    let mut platform = platform();
    let notes = notes(2);
    notes.record_in(&platform);
    let sender = sender(&mut platform, 950, dash_to_credits!(5.0));

    let first_transfer = notes.transfer(0);
    let second_transfer = notes.transfer(1);
    let input = ExecutionInput::from_legacy_form(
        &first_transfer,
        first_transfer.serialize_to_bytes().unwrap().len() as u64,
        &TEST_PLATFORM_V7,
    )
    .expect("expected the execution input");
    let (errors, event) = execute(&platform, &input, &second_transfer);
    assert_matches!(
        errors.as_slice(),
        [ConsensusError::StateError(
            StateError::InvalidShieldedProofError(_)
        )]
    );
    assert!(event.is_none());
    let (errors, event) = execute(&platform, &input, &first_transfer);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(event.is_some());

    let (first_from_asset_lock, _) = shield_from_asset_lock(3_500);
    let (second_from_asset_lock, _) = shield_from_asset_lock(3_600);
    let input = ExecutionInput::from_legacy_form(
        &first_from_asset_lock,
        first_from_asset_lock.serialize_to_bytes().unwrap().len() as u64,
        &TEST_PLATFORM_V7,
    )
    .expect("expected the execution input");
    let (errors, event) = execute(&platform, &input, &second_from_asset_lock);
    assert_matches!(
        errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::BasicECDSAError(_)
        )]
    );
    assert!(event.is_none());

    let first_from_identity = shield_from_identity(&sender, 1).await;
    let second_from_identity = shield_from_identity(&sender, 1).await;
    let input = ExecutionInput::from_legacy_form(
        &first_from_identity,
        first_from_identity.serialize_to_bytes().unwrap().len() as u64,
        &TEST_PLATFORM_V7,
    )
    .expect("expected the execution input");
    let (errors, event) = execute(&platform, &input, &second_from_identity);
    assert_matches!(
        errors.as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::InvalidStateTransitionSignatureError(_)
        )]
    );
    assert!(event.is_none());
    let (errors, _) = execute(&platform, &input, &first_from_identity);
    assert!(errors.is_empty(), "{errors:?}");
}

/// An action that is well formed and proves nothing, revealing the nullifier `seed`
fn unproved_action(seed: u8) -> SerializedAction {
    SerializedAction {
        nullifier: [seed; 32],
        ..create_dummy_serialized_action()
    }
}

/// The kinds with a bundle of their own the tests above do not prove one for, each with well
/// formed fields and amounts that pass their structure and minimum fee rules, and a bundle that
/// does not verify: a shielded withdrawal, an identity top up from the shielded pool, the three
/// token transitions paid from the shielded pool and a private document create of each version.
/// Refused without a fee, alike under both generations.
#[tokio::test]
async fn should_refuse_unproved_bundles_of_every_other_kind_alike_under_both_generations() {
    let platform_version = PlatformVersion::latest();
    let twins = Twins::new();
    let data_contract_id = Identifier::from([1; 32]);
    let token_id = Identifier::from(calculate_token_id(&[1; 32], 0));
    let proof = vec![7; 2720 + 2 * 2272];
    let withdrawal_fee = compute_shielded_withdrawal_fee(2, platform_version).expect("a fee");
    let top_up_fee = compute_shielded_identity_top_up_fee(2, platform_version).expect("a fee");
    let entries = vec![BinaryData::new(vec![1; 32])];
    let document_fee =
        compute_private_document_create_from_shielded_pool_fee(2, 1, 32, platform_version)
            .expect("a fee");
    let mut transitions: Vec<StateTransition> = vec![
        ShieldedWithdrawalTransition::V0(ShieldedWithdrawalTransitionV0 {
            actions: vec![unproved_action(61), unproved_action(62)],
            unshielding_amount: withdrawal_fee
                + 10 * platform_version.system_limits.min_withdrawal_amount,
            anchor: [42; 32],
            proof: proof.clone(),
            binding_signature: [0; 64],
            core_fee_per_byte: 1,
            pooling: Pooling::Never,
            output_script: CoreScript::new_p2pkh([6; 20]),
        })
        .into(),
        IdentityTopUpFromShieldedPoolTransition::V0(IdentityTopUpFromShieldedPoolTransitionV0 {
            identity_id: Identifier::from([2; 32]),
            actions: vec![unproved_action(63), unproved_action(64)],
            top_up_amount: top_up_fee + 1_000_000,
            anchor: [42; 32],
            proof: proof.clone(),
            binding_signature: [0; 64],
        })
        .into(),
        TokenShieldedTransferWithShieldedFeeTransition::V0(
            TokenShieldedTransferWithShieldedFeeTransitionV0 {
                data_contract_id,
                token_contract_position: 0,
                token_id,
                token_actions: vec![unproved_action(65), unproved_action(66)],
                token_anchor: [42; 32],
                token_proof: proof.clone(),
                token_binding_signature: [0; 64],
                fee_actions: vec![unproved_action(67), unproved_action(68)],
                fee_anchor: [43; 32],
                fee_proof: proof.clone(),
                fee_binding_signature: [0; 64],
                credit_amount: compute_token_shielded_transfer_with_shielded_fee_fee(
                    2,
                    2,
                    platform_version,
                )
                .expect("a fee"),
            },
        )
        .into(),
        TokenUnshieldWithShieldedFeeTransition::V0(TokenUnshieldWithShieldedFeeTransitionV0 {
            data_contract_id,
            token_contract_position: 0,
            token_id,
            recipient_id: Identifier::from([3; 32]),
            amount: 10,
            token_actions: vec![unproved_action(69), unproved_action(70)],
            token_anchor: [42; 32],
            token_proof: proof.clone(),
            token_binding_signature: [0; 64],
            fee_actions: vec![unproved_action(71), unproved_action(72)],
            fee_anchor: [43; 32],
            fee_proof: proof.clone(),
            fee_binding_signature: [0; 64],
            credit_amount: compute_token_unshield_with_shielded_fee_fee(2, 2, platform_version)
                .expect("a fee"),
        })
        .into(),
        TokenPurchaseFromShieldedPoolTransition::V0(TokenPurchaseFromShieldedPoolTransitionV0 {
            data_contract_id,
            token_contract_position: 0,
            token_id,
            token_count: 10,
            total_agreed_price: 1_000,
            token_actions: vec![unproved_action(73), unproved_action(74)],
            token_anchor: [42; 32],
            token_proof: proof.clone(),
            token_binding_signature: [0; 64],
            fee_actions: vec![unproved_action(75), unproved_action(76)],
            fee_anchor: [43; 32],
            fee_proof: proof.clone(),
            fee_binding_signature: [0; 64],
            credit_amount: 1_000
                + compute_token_purchase_from_shielded_pool_fee(2, 2, platform_version)
                    .expect("a fee"),
        })
        .into(),
        PrivateDocumentCreateFromShieldedPoolTransition::V0(
            PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                data_contract_id,
                document_type_name: "note".to_string(),
                entries: entries.clone(),
                actions: vec![unproved_action(77), unproved_action(78)],
                value_balance: document_fee,
                anchor: [42; 32],
                proof: proof.clone(),
                binding_signature: [0; 64],
            },
        )
        .into(),
        PrivateDocumentCreateFromShieldedPoolTransition::V1(
            PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                targets: vec![PrivateDocumentEntriesTarget {
                    data_contract_id,
                    document_type_name: "note".to_string(),
                    bucket: 0,
                    entries,
                }],
                actions: vec![unproved_action(79), unproved_action(80)],
                value_balance: document_fee,
                anchor: [42; 32],
                proof,
                binding_signature: [0; 64],
            },
        )
        .into(),
    ];

    for transition in &mut transitions {
        let archive = transition.serialize_to_bytes().unwrap().len() as u64 * 6_750;
        match transition {
            StateTransition::ShieldedWithdrawal(ShieldedWithdrawalTransition::V0(t)) => {
                t.unshielding_amount += archive
            }
            StateTransition::IdentityTopUpFromShieldedPool(
                IdentityTopUpFromShieldedPoolTransition::V0(t),
            ) => t.top_up_amount += archive,
            _ => *exact_amount(transition) += archive,
        }
    }
    let results = twins.process(&transitions);
    for (transition, result) in transitions.iter().zip(&results) {
        assert_matches!(
            result,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )),
            "{}",
            transition.name()
        );
    }
}
