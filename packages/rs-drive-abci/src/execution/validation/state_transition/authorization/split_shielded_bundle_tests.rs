use super::shielded_bundle::take_out_shielded_bundle_witnesses;
use super::tests::WitnessOmitted;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use super::split_authorization_tests::check_tx::{check, unpaid};
use super::{
    ExecutionInput, ShieldedBundleAuthorization, SplitAuthorizationOutcome,
    SplitShieldedBundleAuthorization, StateTransitionAuthorization, TransitionForm,
};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::validation::state_transition::processor::v1::{
    execute_state_transition, tests::{platform, state_at},
};
use crate::execution::validation::state_transition::shielded_common::SignedBundles;
use crate::execution::validation::state_transition::shielded_common::ShieldedBundleVerificationFailure::{ProofInvalid, SignatureInvalid};
use crate::execution::validation::state_transition::test_helpers::{
    create_output_address_for, get_proving_key, insert_anchor_into_state, insert_nullifier_into_state,
    insert_dummy_encrypted_notes, set_pool_total_balance, test_orchard_recipient, TestOrchardProver,
};
use crate::execution::validation::state_transition::tests::{setup_identity, setup_add_key_to_identity};
use crate::platform_types::event_execution_result::EventExecutionResult;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::signer;
use dpp::fee::fee_result::FeeResult;
use dpp::identity::core_script::CoreScript;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Identifier};
use dpp::serialization::{PlatformSerializable, Signable};
use dpp::shielded::builder::{
    build_shielded_transfer_transition, build_split_shielded_transfer_transition,
    build_split_identity_top_up_from_shielded_pool_transition,
    build_split_private_document_create_from_shielded_pool_transition,
    build_split_private_document_create_from_shielded_pool_transition_in_bucket,
    build_split_shielded_withdrawal_transition,
    build_split_token_purchase_from_shielded_pool_transition,
    build_split_token_shielded_transfer_with_shielded_fee_transition,
    build_split_token_unshield_with_shielded_fee_transition, build_split_unshield_transition,
    serialize_authorized_bundle, ShieldedFeePayer, SpendableNote, TokenPoolSpender,
};
use dpp::shielded::{compute_minimum_shielded_fee, compute_shielded_verification_fee, compute_platform_sighash, identity_create_from_shielded_extra_sighash_data, split_bundle_sighash};
use dpp::tokens::calculate_token_id;
use dpp::state_transition::identity_create_from_shielded_pool_transition::{
    derive_identity_id_from_actions, v0::IdentityCreateFromShieldedPoolTransitionV0,
    IdentityCreateFromShieldedPoolTransition,
};
use dpp::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use dpp::state_transition::shielded_transfer_transition::{v0::ShieldedTransferTransitionV0, ShieldedTransferTransition};
use dpp::state_transition::split_form::{
    slot_message, split_signed_part, DecodedStateTransition, RawStateTransition, SplitStateTransition, SplitStateTransitionV0,
};
use dpp::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use dpp::state_transition::{StateTransition, StateTransitionStructureValidation};
use dpp::util::{hash::hash_single, ml_dsa_65_ecdsa_p384};
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;
use grovedb_commitment_tree::{
    Anchor, Builder, BundleType, DashMemo, ExtractedNoteCommitment, FullViewingKey, Hashable,
    MerkleHashOrchard, MerklePath, Note, NoteValue, RandomSeed, Rho, Scope, SpendAuthorizingKey,
    SpendingKey, NOTE_COMMITMENT_TREE_DEPTH,
};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use rand::{rngs::StdRng, SeedableRng};
use std::sync::LazyLock;

const VERSION: &PlatformVersion = &TEST_PLATFORM_V8;
const VALUE: u64 = 20_000_000_000;
const KEY_SEED: u64 = 4200;

fn spend(value: u64) -> (SpendableNote, Anchor) {
    let sk = SpendingKey::from_bytes([42; 32]).unwrap();
    let address = FullViewingKey::from(&sk).address_at(0u32, Scope::External);
    let rho = Rho::from_bytes(&[0; 32]).unwrap();
    let seed = RandomSeed::from_bytes([1; 32], &rho).unwrap();
    let note = Note::from_parts(address, NoteValue::from_raw(value), rho, seed).unwrap();
    let merkle_path = MerklePath::from_parts(
        0,
        [MerkleHashOrchard::empty_leaf(); NOTE_COMMITMENT_TREE_DEPTH],
    );
    let anchor = merkle_path.root(ExtractedNoteCommitment::from(note.commitment()));
    (SpendableNote { note, merkle_path }, anchor)
}

fn decode(raw: &RawStateTransition) -> SplitStateTransitionV0 {
    let DecodedStateTransition::Split(SplitStateTransition::V0(split)) =
        raw.decode(None, VERSION).unwrap()
    else {
        panic!("expected a split transition")
    };
    split
}

fn pair(transition: &StateTransition) -> RawStateTransition {
    RawStateTransition::split(transition, None, VERSION).unwrap()
}

fn input(split: &SplitStateTransitionV0) -> ExecutionInput {
    ExecutionInput::from_split_form(split, VERSION).unwrap()
}

fn authorize(split: &SplitStateTransitionV0) -> SplitAuthorizationOutcome {
    SplitShieldedBundleAuthorization::new(split, VERSION)
        .authorize_detailed(input(split).state_transition(), VERSION)
        .unwrap()
}

fn assert_pair(raw: &RawStateTransition) {
    let complete = decode(raw);
    let pruned = decode(&RawStateTransition {
        transaction: raw.transaction.clone(),
        witness: None,
    });
    let executed = input(&complete);
    assert_eq!(executed.form(), TransitionForm::Split);
    assert_eq!(executed, input(&pruned));
    let legacy = ExecutionInput::from_legacy_form(&complete.transition, 0, VERSION).unwrap();
    assert_eq!(legacy.form(), TransitionForm::Legacy);
    assert_eq!(legacy.state_transition(), executed.state_transition());
    assert_eq!(
        executed.state_transition().serialize_to_bytes().unwrap(),
        input(&pruned)
            .state_transition()
            .serialize_to_bytes()
            .unwrap()
    );
    let mut stripped = executed.state_transition().clone();
    for witness in take_out_shielded_bundle_witnesses(&mut stripped) {
        assert!(witness.holds_only_zeros());
    }
    if let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(create),
    ) = &stripped
    {
        assert!(create
            .public_keys
            .iter()
            .all(|key| key.signature().is_empty()));
    }
    let structure = stripped.validate_structure(VERSION);
    assert!(
        structure.is_valid(),
        "{}: {:?}",
        stripped.name(),
        structure.errors
    );
    assert!(SplitShieldedBundleAuthorization::new(&complete, VERSION)
        .authorize_shielded_bundles(executed.state_transition(), VERSION)
        .unwrap()
        .is_valid());
    assert_matches!(
        authorize(&pruned),
        SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
    );
    assert_matches!(
        SplitShieldedBundleAuthorization::new(&pruned, VERSION)
            .authorize_shielded_bundles(executed.state_transition(), VERSION)
            .unwrap()
            .errors
            .as_slice(),
        [ConsensusError::StateError(
            StateError::InvalidShieldedProofError(_)
        )]
    );
}

static TRANSFER: LazyLock<RawStateTransition> = LazyLock::new(|| transfer(VERSION));

fn transfer(version: &PlatformVersion) -> RawStateTransition {
    let sk = SpendingKey::from_bytes([42; 32]).unwrap();
    let (note, anchor) = spend(VALUE);
    let address = test_orchard_recipient();
    build_split_shielded_transfer_transition(
        vec![note],
        &address,
        5_000_000,
        &address,
        &FullViewingKey::from(&sk),
        &SpendAuthorizingKey::from(&sk),
        anchor,
        &TestOrchardProver,
        [1; 36],
        version,
    )
    .unwrap()
    .0
}

#[test]
fn should_authorize_split_spends_and_reconstruct_the_same_input_after_pruning() {
    let sk = SpendingKey::from_bytes([42; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let ask = SpendAuthorizingKey::from(&sk);
    let address = test_orchard_recipient();
    let (_, anchor) = spend(VALUE);
    let notes = || vec![spend(VALUE).0];
    assert_pair(&TRANSFER);
    assert_pair(
        &build_split_unshield_transition(
            notes(),
            create_output_address_for(3, VERSION),
            7_000_000,
            &address,
            &fvk,
            &ask,
            anchor,
            &TestOrchardProver,
            [2; 36],
            VERSION,
        )
        .unwrap()
        .0,
    );
    assert_pair(
        &build_split_shielded_withdrawal_transition(
            notes(),
            200_000_000,
            CoreScript::new_p2pkh([4; 20]),
            1,
            Pooling::Never,
            &address,
            &fvk,
            &ask,
            anchor,
            &TestOrchardProver,
            [3; 36],
            VERSION,
        )
        .unwrap()
        .0,
    );
    assert_pair(
        &build_split_identity_top_up_from_shielded_pool_transition(
            notes(),
            Identifier::from([5; 32]),
            9_000_000,
            &address,
            &fvk,
            &ask,
            anchor,
            &TestOrchardProver,
            [4; 36],
            VERSION,
        )
        .unwrap()
        .0,
    );
    let entries = vec![BinaryData::new(vec![8; 585])];
    let contract = Identifier::from([0x72; 32]);
    assert_pair(
        &build_split_private_document_create_from_shielded_pool_transition(
            notes(),
            contract,
            "privateContactRequest".into(),
            entries.clone(),
            &address,
            &fvk,
            &ask,
            anchor,
            &TestOrchardProver,
            VERSION,
        )
        .unwrap()
        .0,
    );
    assert_pair(
        &build_split_private_document_create_from_shielded_pool_transition_in_bucket(
            notes(),
            contract,
            "privateContactRequest".into(),
            3,
            entries,
            &address,
            &fvk,
            &ask,
            anchor,
            &TestOrchardProver,
            VERSION,
        )
        .unwrap()
        .0,
    );
}

#[test]
fn should_authorize_token_then_fee_and_refuse_swapped_bundles() {
    let sk = SpendingKey::from_bytes([42; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let ask = SpendAuthorizingKey::from(&sk);
    let address = test_orchard_recipient();
    let contract = Identifier::from([0x72; 32]);
    let token = calculate_token_id(contract.as_bytes(), 0).into();
    let spender = || {
        let (note, anchor) = spend(1_000);
        TokenPoolSpender {
            spends: vec![note],
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor,
        }
    };
    let payer = || {
        let (note, anchor) = spend(VALUE);
        ShieldedFeePayer {
            spends: vec![note],
            change_address: &address,
            fvk: &fvk,
            ask: &ask,
            anchor,
        }
    };
    for raw in [
        build_split_token_shielded_transfer_with_shielded_fee_transition(
            token,
            contract,
            0,
            spender(),
            &address,
            400,
            [5; 36],
            payer(),
            &TestOrchardProver,
            VERSION,
        )
        .unwrap()
        .0,
        build_split_token_unshield_with_shielded_fee_transition(
            token,
            contract,
            0,
            spender(),
            Identifier::from([6; 32]),
            300,
            [6; 36],
            payer(),
            &TestOrchardProver,
            VERSION,
        )
        .unwrap()
        .0,
        build_split_token_purchase_from_shielded_pool_transition(
            token,
            contract,
            0,
            &address,
            &fvk,
            25,
            3_000_000,
            [7; 36],
            payer(),
            &TestOrchardProver,
            VERSION,
        )
        .unwrap()
        .0,
    ] {
        assert_pair(&raw);
        let mut changed = decode(&raw).transition;
        macro_rules! swap_bundles {
            ($st:ident) => {{
                std::mem::swap(&mut $st.token_actions, &mut $st.fee_actions);
                std::mem::swap(&mut $st.token_anchor, &mut $st.fee_anchor);
                std::mem::swap(&mut $st.token_proof, &mut $st.fee_proof);
                std::mem::swap(
                    &mut $st.token_binding_signature,
                    &mut $st.fee_binding_signature,
                );
            }};
        }
        match &mut changed {
            StateTransition::TokenShieldedTransferWithShieldedFee(
                TokenShieldedTransferWithShieldedFeeTransition::V0(st),
            ) => swap_bundles!(st),
            StateTransition::TokenUnshieldWithShieldedFee(
                TokenUnshieldWithShieldedFeeTransition::V0(st),
            ) => swap_bundles!(st),
            StateTransition::TokenPurchaseFromShieldedPool(
                TokenPurchaseFromShieldedPoolTransition::V0(st),
            ) => swap_bundles!(st),
            _ => panic!("expected a pair of bundles"),
        }
        assert_matches!(
            authorize(&decode(&pair(&changed))),
            SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
        );
    }
}

// Sign twice over the same proved actions. The second transaction commits to
// an invalid proof with valid signatures, exercising the proof-only verdict.
struct Creations {
    split: [RawStateTransition; 2],
    legacy: StateTransition,
}

static CREATIONS: LazyLock<Creations> = LazyLock::new(|| {
    let sk = SpendingKey::from_bytes([42; 32]).unwrap();
    let fvk = FullViewingKey::from(&sk);
    let (spend, anchor) = spend(VALUE);
    let denomination = VERSION
        .drive_abci
        .validation_and_processing
        .event_constants
        .shielded_identity_create_denominations
        .iter()
        .copied()
        .filter(|d| *d < VALUE)
        .max()
        .unwrap();
    let mut builder = Builder::<DashMemo>::new(BundleType::DEFAULT, anchor);
    builder
        .add_spend(fvk.clone(), spend.note, spend.merkle_path)
        .unwrap();
    builder
        .add_output(
            None,
            fvk.address_at(1u32, Scope::Internal),
            NoteValue::from_raw(VALUE - denomination),
            [0; 36],
        )
        .unwrap();
    let mut rng = StdRng::seed_from_u64(73);
    let proved = builder
        .build::<i64>(&mut rng)
        .unwrap()
        .unwrap()
        .0
        .create_proof(get_proving_key(), &mut rng)
        .unwrap();
    let mut sign = |hash| {
        serialize_authorized_bundle(
            &proved
                .clone()
                .apply_signatures(&mut rng, hash, &[SpendAuthorizingKey::from(&sk)])
                .unwrap(),
        )
    };
    let fields = sign([0; 32]);
    let (master, master_private_key) = IdentityPublicKey::random_key_with_private_key_bytes(
        0,
        &mut StdRng::seed_from_u64(KEY_SEED),
        Purpose::AUTHENTICATION,
        SecurityLevel::MASTER,
        KeyType::ML_DSA_65_ECDSA_P384,
        None,
        VERSION,
    )
    .unwrap();
    let (encryption, secret) = IdentityPublicKey::random_key_with_known_attributes(
        1,
        &mut StdRng::seed_from_u64(KEY_SEED + 1),
        Purpose::ENCRYPTION,
        SecurityLevel::MEDIUM,
        KeyType::ECDSA_SECP256K1,
        None,
        VERSION,
    )
    .unwrap();
    // A hash key has no possession slot.
    let (hashed, _) = IdentityPublicKey::random_key_with_known_attributes(
        2,
        &mut StdRng::seed_from_u64(KEY_SEED + 2),
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ML_DSA_65_HASH256,
        None,
        VERSION,
    )
    .unwrap();
    let mut create = IdentityCreateFromShieldedPoolTransitionV0 {
        public_keys: vec![master.into(), encryption.into(), hashed.into()],
        denomination,
        identity_id: derive_identity_id_from_actions(&fields.actions),
        actions: fields.actions,
        anchor: fields.anchor,
        proof: fields.proof,
        binding_signature: fields.binding_signature,
        send_to_address_on_creation_failure: create_output_address_for(43, VERSION),
    };
    let extra = identity_create_from_shielded_extra_sighash_data(
        &create.identity_id.to_buffer(),
        denomination,
        &create.send_to_address_on_creation_failure,
        &create.public_keys,
        VERSION,
    )
    .unwrap();
    let signed = sign(compute_platform_sighash(
        &proved.commitment().into(),
        &extra,
    ));
    create.actions = signed.actions;
    create.binding_signature = signed.binding_signature;
    let legacy: StateTransition =
        IdentityCreateFromShieldedPoolTransition::V0(create.clone()).into();
    let message = legacy.signable_bytes().unwrap();
    let master_private_key =
        ml_dsa_65_ecdsa_p384::private_key_from_slice(&master_private_key).unwrap();
    create.public_keys[0].set_signature(
        ml_dsa_65_ecdsa_p384::sign(&message, master_private_key)
            .unwrap()
            .into(),
    );
    create.public_keys[1].set_signature(signer::sign(&message, &secret).unwrap().to_vec().into());
    let legacy = IdentityCreateFromShieldedPoolTransition::V0(create.clone()).into();
    let split = [false, true].map(|bad_proof| {
        if bad_proof {
            create.proof[100] ^= 1;
        }
        let unsigned = IdentityCreateFromShieldedPoolTransition::V0(create.clone()).into();
        let message = split_signed_part(&unsigned, VERSION).unwrap();
        let signed = sign(split_bundle_sighash(&message, 0));
        create.actions = signed.actions;
        create.binding_signature = signed.binding_signature;
        create.public_keys[0].set_signature(
            ml_dsa_65_ecdsa_p384::sign(&slot_message(&message, 0).unwrap(), master_private_key)
                .unwrap()
                .into(),
        );
        create.public_keys[1].set_signature(
            signer::sign(&slot_message(&message, 1).unwrap(), &secret)
                .unwrap()
                .to_vec()
                .into(),
        );
        pair(&IdentityCreateFromShieldedPoolTransition::V0(create.clone()).into())
    });
    Creations { split, legacy }
});

fn corrupt_creation(
    raw: &RawStateTransition,
    change: impl FnOnce(&mut IdentityCreateFromShieldedPoolTransitionV0),
) -> SplitStateTransitionV0 {
    let mut st = decode(raw).transition;
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(create),
    ) = &mut st
    else {
        panic!("expected a shielded identity creation")
    };
    change(create);
    decode(&pair(&st))
}

fn change_recovery_header(create: &mut IdentityCreateFromShieldedPoolTransitionV0) {
    let mut signature = create.public_keys[1].signature().to_vec();
    signature[0] = if signature[0] == 31 { 32 } else { 31 };
    create.public_keys[1].set_signature(signature.into());
}

#[test]
fn should_verify_every_possession_before_bundle_signatures_and_signed_proofs() {
    assert_pair(&CREATIONS.split[0]);
    assert_matches!(
        authorize(&decode(&CREATIONS.split[1])),
        SplitAuthorizationOutcome::InvalidBundle(ProofInvalid)
    );
    for raw in &CREATIONS.split {
        let bad_pop = corrupt_creation(raw, change_recovery_header);
        assert_matches!(
            authorize(&bad_pop),
            SplitAuthorizationOutcome::InvalidProofOfPossession(1)
        );
        let both = corrupt_creation(raw, |create| {
            create.public_keys[0]
                .set_signature(vec![0; ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE].into());
            create.binding_signature = [0; 64];
        });
        assert_matches!(
            authorize(&both),
            SplitAuthorizationOutcome::InvalidProofOfPossession(0)
        );
        let bad_spend = corrupt_creation(raw, |create| create.actions[0].spend_auth_sig[0] ^= 1);
        assert_matches!(
            authorize(&bad_spend),
            SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
        );
    }
}

fn funded_platform(duplicate: bool) -> TempPlatform<MockCoreRPCLike> {
    let mut platform = platform();
    let (_, anchor) = spend(VALUE);
    insert_dummy_encrypted_notes(
        &platform,
        VERSION
            .drive_abci
            .validation_and_processing
            .event_constants
            .minimum_pool_notes_for_outgoing
            .max(1),
    );
    insert_anchor_into_state(&platform, &anchor.to_bytes());
    set_pool_total_balance(&platform, VALUE);
    if duplicate {
        let (mut other, mut signer, _) = setup_identity(&mut platform, 91, 0);
        setup_add_key_to_identity(
            &mut platform,
            &mut other,
            &mut signer,
            // The data of the creation's key 1, held already by another identity.
            KEY_SEED + 1,
            2,
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
        );
    }
    platform
}

fn root(platform: &TempPlatform<MockCoreRPCLike>) -> [u8; 32] {
    platform
        .drive
        .grove
        .root_hash(None, &VERSION.drive.grove_version)
        .unwrap()
        .unwrap()
}

#[derive(Debug, PartialEq)]
struct Applied {
    event: String,
    estimated: Option<FeeResult>,
    charged: FeeResult,
    result: String,
    credited: u64,
    root: [u8; 32],
}

fn apply(
    input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    duplicate: bool,
    version: &PlatformVersion,
) -> Applied {
    let platform = funded_platform(duplicate);
    let initial = root(&platform);
    let state = state_at(&platform, version.protocol_version);
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let block = BlockInfo::default();
    let tx = platform.drive.grove.start_transaction();
    let validation = execute_state_transition(
        &platform_ref,
        &block,
        input,
        authorization,
        Some(&tx),
        version,
    )
    .unwrap();
    let event = validation
        .data
        .unwrap_or_else(|| panic!("unpaid: {:?}", validation.errors));
    // ExecutionEvent has no serialization or equality implementation. Include every
    // field of both variants, then compare the actual fees and committed Drive root.
    let description = match &event {
        ExecutionEvent::PaidFromShieldedPool {
            operations,
            fees_to_add_to_pool,
            added_to_balance_outputs,
            chargeable_failure,
            archive_fee,
        } => {
            assert_eq!(*chargeable_failure, duplicate);
            format!("{archive_fee} {operations:?} {fees_to_add_to_pool:?} {added_to_balance_outputs:?} {chargeable_failure:?}")
        }
        ExecutionEvent::PaidFromShieldedPoolToNewIdentity {
            identity,
            operations,
            execution_operations,
            denomination,
            additional_fixed_fee_cost,
            archive_fee,
        } => {
            assert!(!duplicate);
            assert_eq!(
                *additional_fixed_fee_cost,
                Some(compute_shielded_verification_fee(2, version).unwrap())
            );
            format!("{archive_fee} {identity:?} {operations:?} {execution_operations:?} {denomination:?} {additional_fixed_fee_cost:?}")
        }
        _ => panic!("unexpected event"),
    };
    let result = platform
        .platform
        .execute_event(event, validation.errors, &block, &tx, None, &mut 0, version)
        .unwrap();
    let summary = format!("{result:?}");
    let (estimated, charged) = match result {
        EventExecutionResult::SuccessfulPaidExecution(estimated, fee) if !duplicate => {
            (estimated, fee)
        }
        EventExecutionResult::UnsuccessfulPaidExecution(estimated, fee, errors) if duplicate => {
            assert_matches!(
                errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::DuplicatedIdentityPublicKeyIdStateError(_)
                )]
            );
            (estimated, fee)
        }
        _ => panic!("unexpected result: {summary}"),
    };
    assert!(charged.total_base_fee() > 0);
    platform
        .drive
        .grove
        .commit_transaction(tx)
        .unwrap()
        .unwrap();
    let root = root(&platform);
    assert_ne!(initial, root);
    let credited = match input.state_transition() {
        StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(create),
        ) => {
            let balance = platform
                .drive
                .fetch_identity_balance(create.identity_id.to_buffer(), None, version)
                .unwrap();
            if duplicate {
                assert_eq!(balance, None);
                platform
                    .drive
                    .fetch_balance_and_nonce(
                        &create.send_to_address_on_creation_failure,
                        None,
                        version,
                    )
                    .unwrap()
                    .unwrap_or_default()
                    .1
            } else {
                balance.unwrap()
            }
        }
        StateTransition::ShieldedTransfer(_) => {
            assert_eq!(
                charged.processing_fee + charged.storage_fee,
                compute_minimum_shielded_fee(2, version).unwrap()
            );
            0
        }
        _ => panic!("unexpected transition"),
    };
    Applied {
        credited,
        event: description,
        estimated,
        charged,
        result: summary,
        root,
    }
}

#[test]
fn should_check_tx_recheck_evicted_pool_spend_without_proof_capacity() {
    let platform = funded_platform(false);
    assert_eq!(check(&platform, &TRANSFER, FirstTimeCheck, VERSION).code, 0);
    let verifier = &platform.check_tx_proof_verifier;
    verifier.evict_split_admission(TRANSFER.id(), VERSION.protocol_version);
    let _capacity = verifier.try_acquire(usize::MAX).unwrap();
    let before = SignedBundles::verification_counts();
    assert!(before.0 > 0 && before.1 > 0);
    assert_eq!(check(&platform, &TRANSFER, Recheck, VERSION).code, 0);
    assert!(verifier
        .admitted_keys(TRANSFER.id(), VERSION.protocol_version)
        .is_none());
    assert_eq!(SignedBundles::verification_counts(), before);
}

#[test]
fn should_check_tx_standalone_bundles_once_and_still_refuse_consumed_nullifiers() {
    let empty = platform();
    let capacity = empty
        .check_tx_proof_verifier
        .try_acquire(usize::MAX)
        .unwrap();
    // Missing pool state must refuse the spend before it needs a proof permit.
    unpaid(check(&empty, &TRANSFER, FirstTimeCheck, VERSION));
    drop(capacity);
    for raw in [&*TRANSFER, &CREATIONS.split[0]] {
        let platform = funded_platform(false);
        if raw == &CREATIONS.split[0] {
            let bad_pop = corrupt_creation(raw, change_recovery_header);
            for level in [FirstTimeCheck, Recheck] {
                unpaid(check(&platform, &pair(&bad_pop.transition), level, VERSION));
            }
            let failed_proof = check(&platform, &CREATIONS.split[1], FirstTimeCheck, VERSION);
            assert_eq!(failed_proof.code, 40902);
            unpaid(failed_proof);
        }
        let mut changed = raw.clone();
        let witness = changed.witness.as_mut().unwrap();
        *witness.last_mut().unwrap() ^= 1;
        changed.transaction[2..34].copy_from_slice(&hash_single(witness));
        let refusal = check(&platform, &changed, FirstTimeCheck, VERSION);
        assert_eq!(refusal.code, 40902);
        unpaid(refusal);
        assert_eq!(check(&platform, raw, FirstTimeCheck, VERSION).code, 0);
        let _capacity = platform
            .check_tx_proof_verifier
            .try_acquire(usize::MAX)
            .unwrap();
        assert_eq!(check(&platform, raw, Recheck, VERSION).code, 0);
        let nullifier = match decode(raw).transition {
            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(t)) => {
                t.actions[0].nullifier
            }
            StateTransition::IdentityCreateFromShieldedPool(
                IdentityCreateFromShieldedPoolTransition::V0(t),
            ) => t.actions[0].nullifier,
            _ => panic!("expected a credit pool spend"),
        };
        insert_nullifier_into_state(&platform, &nullifier);
        unpaid(check(&platform, raw, Recheck, VERSION));
    }
}

#[test]
fn should_commit_identical_events_fees_and_state_with_or_without_the_witness() {
    let legacy = &CREATIONS.legacy;
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(create),
    ) = legacy
    else {
        panic!("expected an identity create")
    };
    let denomination = create.denomination;
    let len = legacy.serialize_to_bytes().unwrap().len() as u64;
    let legacy_input = ExecutionInput::from_legacy_form(legacy, len, VERSION).unwrap();
    let version = VERSION;
    let charged = apply(&legacy_input, legacy, true, version).charged;
    assert!(charged.total_base_fee() < denomination);
    let penalty = charged.storage_fee + charged.processing_fee;
    let spend = &*TRANSFER;
    for (raw, duplicate) in [
        (spend, false),
        (&CREATIONS.split[0], false),
        (&CREATIONS.split[0], true),
    ] {
        let complete = decode(raw);
        let pruned = decode(&RawStateTransition {
            transaction: raw.transaction.clone(),
            witness: None,
        });
        let full = ExecutionInput::from_split_form(&complete, version).unwrap();
        let replay = ExecutionInput::from_split_form(&pruned, version).unwrap();
        assert_eq!(full, replay);
        let applied = apply(
            &full,
            &SplitShieldedBundleAuthorization::new(&complete, version),
            duplicate,
            version,
        );
        assert_eq!(applied, apply(&replay, &WitnessOmitted, duplicate, version));
        let split_archive =
            6_750 * raw.transaction.len() as u64 + 844 * raw.witness.as_ref().unwrap().len() as u64;
        assert_eq!(applied.charged.archive_fee, split_archive);
        if matches!(complete.transition, StateTransition::ShieldedTransfer(_)) {
            continue;
        }
        let original = apply(&legacy_input, legacy, duplicate, version);
        let legacy_archive = 6_750 * len;
        assert_eq!(original.charged.archive_fee, legacy_archive);
        assert!(legacy_archive > split_archive);
        for (outcome, archive) in [(&original, legacy_archive), (&applied, split_archive)] {
            let expected_fee = if duplicate {
                (penalty + archive).min(denomination)
            } else {
                outcome.charged.storage_fee + outcome.charged.processing_fee + archive
            };
            assert_eq!(outcome.charged.total_base_fee(), expected_fee);
            assert_eq!(outcome.credited, denomination - expected_fee);
        }
        if !duplicate {
            let delta = legacy_archive - split_archive;
            assert_eq!(
                original.charged.total_base_fee() - applied.charged.total_base_fee(),
                delta
            );
            assert_eq!(applied.credited - original.credited, delta);
        }
    }
}

#[test]
fn should_refuse_invalid_witnesses_unpaid_before_the_duplicate_key_fallback() {
    let platform = funded_platform(true);
    let initial = root(&platform);
    let state = state_at(&platform, VERSION.protocol_version);
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let raw = &CREATIONS.split[0];
    for (split, bad_pop) in [
        (corrupt_creation(raw, change_recovery_header), true),
        (
            corrupt_creation(raw, |create| create.binding_signature[1] ^= 1),
            false,
        ),
        (decode(&CREATIONS.split[1]), false),
    ] {
        let result = execute_state_transition(
            &platform_ref,
            &BlockInfo::default(),
            &input(&split),
            &SplitShieldedBundleAuthorization::new(&split, VERSION),
            None,
            VERSION,
        )
        .unwrap();
        assert!(result.data.is_none());
        if bad_pop {
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::SignatureError(_)]
            );
        } else {
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::InvalidShieldedProofError(_)
                )]
            );
        }
        assert_eq!(root(&platform), initial);
    }
}

#[test]
fn should_refuse_noncanonical_signatures_duplicate_keys_and_identity_binding_keys() {
    let change = |mutate: fn(&mut ShieldedTransferTransitionV0)| {
        let mut transition = decode(&TRANSFER).transition;
        let StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(st)) = &mut transition
        else {
            panic!("expected a transfer")
        };
        mutate(st);
        assert_matches!(
            authorize(&decode(&pair(&transition))),
            SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
        );
    };
    change(|st| st.actions[0].spend_auth_sig[1] ^= 1);
    change(|st| st.binding_signature[1] ^= 1);
    change(|st| st.actions[0].spend_auth_sig[..32].fill(0xff));
    change(|st| st.actions[0].spend_auth_sig[32..].fill(0xff));
    change(|st| st.binding_signature[..32].fill(0xff));
    change(|st| st.binding_signature[32..].fill(0xff));
    change(|st| {
        st.actions[1].rk = st.actions[0].rk;
        st.actions[1].spend_auth_sig = st.actions[0].spend_auth_sig;
    });
    change(|st| {
        st.value_balance = 0;
        for action in &mut st.actions {
            action.cv_net = [0; 32];
        }
        st.binding_signature = [0; 64];
    });
}

#[test]
fn should_refuse_another_input_or_an_uncommitted_or_misshapen_proof() {
    let split = decode(&TRANSFER);
    let mut other = input(&split).state_transition().clone();
    let StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(st)) = &mut other else {
        panic!("expected a transfer")
    };
    st.value_balance += 1;
    assert_matches!(
        SplitShieldedBundleAuthorization::new(&split, VERSION)
            .authorize_detailed(&other, VERSION)
            .unwrap(),
        SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
    );

    // Update the outer commitment, leaving the signed proof declaration intact.
    for short in [false, true] {
        let mut changed = TRANSFER.clone();
        let witness = changed.witness.as_mut().unwrap();
        if short {
            witness[1] -= 1;
            witness.remove(100);
        } else {
            witness[100] ^= 1;
        }
        changed.transaction[2..34].copy_from_slice(&hash_single(witness));
        assert!(changed.decode(None, VERSION).is_err());

        let mut joined = decode(&TRANSFER);
        let StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(st)) =
            &mut joined.transition
        else {
            panic!("expected a transfer")
        };
        if short {
            st.proof.pop();
        } else {
            st.proof[100] ^= 1;
        }
        assert_matches!(
            authorize(&joined),
            SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
        );
    }
}

#[test]
fn should_refuse_a_legacy_signature_under_the_split_sighash() {
    let sk = SpendingKey::from_bytes([42; 32]).unwrap();
    let (note, anchor) = spend(VALUE);
    let address = test_orchard_recipient();
    let (legacy, _) = build_shielded_transfer_transition(
        vec![note],
        &address,
        5_000_000,
        &address,
        &FullViewingKey::from(&sk),
        &SpendAuthorizingKey::from(&sk),
        anchor,
        &TestOrchardProver,
        [1; 36],
        VERSION,
    )
    .unwrap();
    let execution = ExecutionInput::from_legacy_form(&legacy, 0, VERSION).unwrap();
    assert!(legacy
        .authorize_shielded_bundles(execution.state_transition(), VERSION)
        .unwrap()
        .is_valid());
    assert_matches!(
        authorize(&decode(&pair(&legacy))),
        SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
    );
}

#[test]
fn should_refuse_split_spends_at_inactive_versions() {
    let split = decode(&TRANSFER);
    assert_matches!(
        ExecutionInput::from_split_form(&split, PlatformVersion::get(15).unwrap()),
        Err(ProtocolError::ConsensusError(error)) if matches!(*error, ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_)))
    );
}
