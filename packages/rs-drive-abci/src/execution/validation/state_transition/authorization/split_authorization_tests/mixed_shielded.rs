mod archive_settlement;

use super::addresses::script_input;
use super::*;
use super::check_tx::{check, unpaid};
use crate::execution::check_tx::CheckTxInput;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::shield_from_asset_lock::{
    transform_shield_from_asset_lock_into_action, ShieldFromAssetLockToTransform,
};
use crate::execution::validation::state_transition::shield_from_identity::{
    transform_shield_from_identity_into_action, ShieldFromIdentityToTransform,
};
use crate::execution::validation::state_transition::processor::v1::tests::Sender;
use crate::execution::validation::state_transition::ValidationMode;
use crate::execution::validation::state_transition::authorization::{
    AddressInputDeclaration, ShieldedBundleAuthorization, SplitAuthorizationOutcome,
};
use crate::execution::validation::state_transition::processor::v1::address_witness_and_proof_tests::{
    with_tampered_witness, Addresses,
};
use crate::execution::validation::state_transition::shielded_common::{
    ShieldedBundleVerificationFailure, SignedBundles,
};
use crate::execution::validation::state_transition::test_helpers::{
    create_output_address_for, get_proving_key, insert_nullifier_into_state, test_orchard_recipient,
    TestOrchardProver,
};
use dpp::fee::min_fee_with_user_fee_increase::min_fee_with_user_fee_increase;
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressKeySet, AddressKeySetKey, P2pqkhWitnessForm, PlatformAddress,
};
use dpp::consensus::state::state_error::StateError;
use dpp::dashcore::consensus::serialize;
use dpp::dashcore_rpc::{json::GetRawTransactionResult, Error as CoreError};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::{
    build_shield_from_identity_transition, build_split_shield_from_asset_lock_transition,
    build_split_shield_from_identity_transition, build_split_shield_transition,
    serialize_authorized_bundle, SerializedBundle,
};
use dpp::shielded::{
    compute_shielded_identity_balance_write_fee, compute_shielded_verification_fee,
    split_bundle_sighash,
};
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::shield_from_identity_transition::{
    v0::ShieldFromIdentityTransitionV0, ShieldFromIdentityTransition,
};
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::split_form::{sign::AddressInput, AddressSlot};
use dpp::state_transition::StateTransitionStructureValidation;
use dpp::ProtocolError;
use dpp::version::DefaultForPlatformVersion;
use drive::state_transition_action::StateTransitionAction;
use grovedb_commitment_tree::{Anchor, Builder, BundleType, DashMemo, Flags, NoteValue};
use platform_version::version::mocks::v9_test::TEST_PLATFORM_V9;
use platform_version::version::{mocks::v7_test::TEST_PLATFORM_V7, v16::PLATFORM_V16};
use rand::RngCore;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn pool(p: &Platform) -> u64 {
    p.drive
        .read_shielded_pool_total_balance(None, &mut vec![], VERSION)
        .unwrap()
}

fn copy_pair(split: &SplitStateTransitionV0) -> SplitStateTransitionV0 {
    SplitStateTransitionV0 {
        transition: split.transition.clone(),
        signed_part: split.signed_part.clone(),
        slots: split.slots.clone(),
        witness_present: split.witness_present,
    }
}

fn mixed_pair(mut raw: RawStateTransition) -> (SplitStateTransitionV0, SplitStateTransitionV0) {
    let complete = decode(&raw);
    raw.witness = None;
    let pruned = decode(&raw);
    let full = input(&complete);
    let replay = input(&pruned);
    assert_eq!(full, replay);
    assert_eq!(
        full.state_transition().serialize_to_bytes().unwrap(),
        replay.state_transition().serialize_to_bytes().unwrap()
    );
    assert_eq!(full.split_transaction_len().unwrap(), raw.transaction.len());
    let structure = full.state_transition().validate_structure(&PLATFORM_V16);
    assert!(structure.is_valid(), "{:?}", structure.errors);
    for version in [PlatformVersion::get(15).unwrap(), &TEST_PLATFORM_V7] {
        for split in [&complete, &pruned] {
            assert_matches!(
                ExecutionInput::from_split_form(split, version),
                Err(ProtocolError::ConsensusError(error)) if matches!(*error, ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_)))
            );
        }
        assert_matches!(
            SplitStateTransitionAuthorization::new(&complete, VERSION)
                .authorize_shielded_bundles(full.state_transition(), version),
            Err(Error::Protocol(
                ProtocolError::UnsupportedVersionMismatch { .. }
            ))
        );
    }

    let mut changed = copy_pair(&complete);
    let mut other = full.state_transition().clone();
    for transition in [&mut changed.transition, &mut other] {
        match transition {
            StateTransition::Shield(ShieldTransition::V0(st)) => st.amount += 1,
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) => {
                st.value_balance += 1
            }
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => {
                st.amount += 1
            }
            _ => panic!("unexpected mixed transition"),
        }
    }
    for (auth, transition) in [
        (&pruned, full.state_transition()),
        (&complete, &other),
        (&changed, &other),
    ] {
        assert_matches!(
            SplitStateTransitionAuthorization::new(auth, VERSION)
                .authorize_shielded_bundles(transition, VERSION)
                .unwrap()
                .errors
                .as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        );
    }
    (complete, pruned)
}

// Inspect the operations of both executions before settlement consumes them.
fn commit_mixed(
    platforms: &[Platform; 2],
    complete: &SplitStateTransitionV0,
    pruned: &SplitStateTransitionV0,
    success: bool,
    version: &PlatformVersion,
) -> FeeResult {
    let execute = |platform: &Platform,
                   split: &SplitStateTransitionV0,
                   auth: &dyn StateTransitionAuthorization| {
        apply_checked(
            platform,
            &ExecutionInput::from_split_form(split, version).unwrap(),
            auth,
            success,
            |event, errors| check_event(split, event, errors, version),
            version,
        )
        .unwrap()
    };
    let full = execute(
        &platforms[0],
        complete,
        &SplitStateTransitionAuthorization::new(complete, version),
    );
    let replay = execute(&platforms[1], pruned, &WitnessOmitted);
    assert_eq!(full, replay);
    full.1
}

fn check_event(
    split: &SplitStateTransitionV0,
    event: &ExecutionEvent,
    errors: &[ConsensusError],
    version: &PlatformVersion,
) {
    match &split.transition {
        StateTransition::Shield(ShieldTransition::V0(st)) => {
            let ExecutionEvent::PaidFromAddressInputs {
                execution_operations,
                additional_fixed_fee_cost,
                ..
            } = event
            else {
                panic!("expected address payment")
            };
            let mut signatures = BTreeMap::new();
            for op in execution_operations {
                if let ValidationOperation::SignatureVerification(sig) = op {
                    *signatures.entry(sig.signature_type).or_insert(0) += 1;
                }
            }
            let expected = match split.slots.as_slice() {
                [SlotDeclaration::Address(AddressSlot::P2sh { checks: 2 }), SlotDeclaration::ShieldedBundle { .. }] => {
                    BTreeMap::from([(KeyType::ECDSA_SECP256K1, 2)])
                }
                [SlotDeclaration::Address(AddressSlot::P2pqkhStoredKey { .. }), SlotDeclaration::ShieldedBundle { .. }] => {
                    BTreeMap::from([(KeyType::ML_DSA_65, 1)])
                }
                // One P2PKH and two P2SH checks, both P2PQKH keys and two P2PQSH signers.
                _ => BTreeMap::from([
                    (KeyType::ECDSA_SECP256K1, 3),
                    (KeyType::ML_DSA_65, 2),
                    (KeyType::ML_DSA_65_ECDSA_P384, 2),
                ]),
            };
            assert_eq!(signatures, expected);
            assert_eq!(
                *additional_fixed_fee_cost,
                Some(compute_shielded_verification_fee(st.actions.len(), version).unwrap())
            );
        }
        StateTransition::ShieldFromAssetLock(_) => {
            let ExecutionEvent::PaidFromAssetLockToPool {
                execution_operations,
                ..
            } = event
            else {
                panic!("expected asset lock payment")
            };
            let hashes: Vec<_> = execution_operations
                .iter()
                .filter_map(|op| match op {
                    ValidationOperation::DoubleSha256(blocks) => Some(*blocks),
                    _ => None,
                })
                .collect();
            assert_eq!(
                hashes,
                [sha256_block_count(split.transaction_len(), version).unwrap()]
            );
        }
        StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => {
            let ExecutionEvent::Paid {
                execution_operations,
                additional_fixed_fee_cost,
                user_fee_increase,
                ..
            } = event
            else {
                panic!("expected identity payment")
            };
            assert_eq!(*user_fee_increase, st.user_fee_increase);
            let verification =
                compute_shielded_verification_fee(st.actions.len(), version).unwrap();
            let fees: Vec<_> = execution_operations
                .iter()
                .filter_map(|op| match op {
                    ValidationOperation::PrecalculatedOperation(fee) => Some(fee.processing_fee),
                    _ => None,
                })
                .collect();
            assert!(fees.iter().any(|fee| *fee > 0 && *fee != verification));
            if errors.is_empty() {
                assert_eq!(*additional_fixed_fee_cost, Some(verification));
                assert!(!fees.contains(&verification));
            } else {
                assert_matches!(
                    errors,
                    [ConsensusError::StateError(
                        StateError::NullifierAlreadySpentError(_)
                    )]
                );
                assert!(additional_fixed_fee_cost.is_none());
                assert_eq!(
                    fees.iter().filter(|&&fee| fee == verification).count(),
                    1,
                    "{fees:?}"
                );
                assert!(!fees.contains(
                    &version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .shielded_proof_verification_failure
                ));
            }
        }
        _ => panic!("unexpected mixed transition"),
    }
}

// Orchard draws a 32-byte spending key and a 32-byte note seed for each
// dummy spend. Replay the first note's randomness for the second, then
// let the builder draw distinct randomizers for the spend signatures.
struct RepeatedNoteRng {
    rng: StdRng,
    draws: usize,
}

impl RngCore for RepeatedNoteRng {
    fn next_u32(&mut self) -> u32 {
        self.rng.next_u32()
    }

    fn next_u64(&mut self) -> u64 {
        self.rng.next_u64()
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        if dest.len() == 32 {
            self.draws += 1;
            if self.draws == 3 {
                self.rng = StdRng::seed_from_u64(456);
            }
        }
        self.rng.fill_bytes(dest);
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

enum BundleFixture {
    DamagedProof,
    RepeatedNullifier,
}

pub(super) fn signed_bad_proof(transition: StateTransition) -> StateTransition {
    with_bundle(transition, BundleFixture::DamagedProof)
}

// Build and sign after choosing the dummy spends and proof bytes so the
// signatures cover exactly the content the processor will authorize.
fn with_bundle(mut transition: StateTransition, fixture: BundleFixture) -> StateTransition {
    let amount = match &transition {
        StateTransition::Shield(ShieldTransition::V0(st)) => st.amount,
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) => {
            st.value_balance
        }
        StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => st.amount,
        _ => panic!("expected a shield"),
    };
    let mut rng = StdRng::seed_from_u64(455);
    let mut builder = Builder::<DashMemo>::new(
        BundleType::Transactional {
            flags: Flags::SPENDS_DISABLED,
            bundle_required: false,
        },
        Anchor::empty_tree(),
    );
    builder
        .add_output(
            None,
            (&test_orchard_recipient()).into(),
            NoteValue::from_raw(amount),
            [0; 36],
        )
        .unwrap();
    let proved = match fixture {
        BundleFixture::DamagedProof => builder.build::<i64>(&mut rng),
        // Give the two dummy spends identical notes. Proof creation and
        // signing still use the ordinary seeded RNG.
        BundleFixture::RepeatedNullifier => builder.build::<i64>(RepeatedNoteRng {
            rng: StdRng::seed_from_u64(456),
            draws: 0,
        }),
    }
    .unwrap()
    .unwrap()
    .0;
    let proved = orchard_prover::create_proof(proved, get_proving_key(), &mut rng).unwrap();
    let mut sign_bundle = |hash| {
        let mut fields = serialize_authorized_bundle(
            &proved
                .clone()
                .apply_signatures(&mut rng, hash, &[])
                .unwrap(),
        );
        if matches!(fixture, BundleFixture::DamagedProof) {
            fields.proof[100] ^= 1;
        }
        fields
    };
    let set_bundle = |transition: &mut StateTransition, bundle: SerializedBundle| {
        let (actions, proof, binding) = match transition {
            StateTransition::Shield(ShieldTransition::V0(st)) => {
                (&mut st.actions, &mut st.proof, &mut st.binding_signature)
            }
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) => {
                (&mut st.actions, &mut st.proof, &mut st.binding_signature)
            }
            StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => {
                (&mut st.actions, &mut st.proof, &mut st.binding_signature)
            }
            _ => panic!("expected a shield"),
        };
        *actions = bundle.actions;
        *proof = bundle.proof;
        *binding = bundle.binding_signature;
    };
    set_bundle(&mut transition, sign_bundle([0; 32]));
    let message = split_signed_part(&transition, VERSION).unwrap();
    set_bundle(
        &mut transition,
        sign_bundle(split_bundle_sighash(&message, 0)),
    );
    transition
}

fn assert_bad_proof(p: &Platform, split: &SplitStateTransitionV0) {
    assert_matches!(
        SplitStateTransitionAuthorization::new(split, VERSION)
            .authorize_detailed(input(split).state_transition(), VERSION)
            .unwrap(),
        SplitAuthorizationOutcome::InvalidBundle(ShieldedBundleVerificationFailure::ProofInvalid)
    );
    assert_bad_bundle(p, split);
}

fn invalid_binding(split: &SplitStateTransitionV0) -> SplitStateTransitionV0 {
    let mut bad = copy_pair(split);
    let signature = match &mut bad.transition {
        StateTransition::Shield(ShieldTransition::V0(st)) => &mut st.binding_signature,
        StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V1(st)) => {
            &mut st.binding_signature
        }
        StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) => {
            &mut st.binding_signature
        }
        _ => panic!("expected an outputs-only bundle"),
    };
    signature[0] ^= 1;
    assert!(bad.matches_signed_part(VERSION).unwrap());
    bad
}

fn assert_bad_bundle(p: &Platform, split: &SplitStateTransitionV0) {
    assert_matches!(
        assert_unpaid(p, split),
        ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
    );
}

fn assert_bad_signature(p: &Platform, split: &SplitStateTransitionV0) {
    let mut bad = copy_pair(split);
    bad.transition.set_signature(vec![0; 65].into());
    assert_matches!(assert_unpaid(p, &bad), ConsensusError::SignatureError(_));
}

#[test]
fn should_check_tx_recheck_chain_asset_lock_without_core_and_refuse_a_spent_lock() {
    let mut p = platform();
    let (instant, key) = asset_lock(913);
    let outpoint = instant.out_point().unwrap();
    let transaction = instant.transaction().unwrap().clone();
    let raw = build_split_shield_from_asset_lock_transition(
        &test_orchard_recipient(),
        dash_to_credits!(0.9),
        AssetLockProof::Chain(ChainAssetLockProof::new(0, outpoint.into())),
        &key.try_into().unwrap(),
        &TestOrchardProver,
        [0; 36],
        None,
        Some(create_output_address_for(91, VERSION)),
        0,
        VERSION,
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let rpc_calls = calls.clone();
    p.core_rpc
        .expect_get_optional_transaction_extended_info()
        .returning(move |txid| {
            assert_eq!(*txid, transaction.txid());
            if rpc_calls.fetch_add(1, Ordering::SeqCst) > 0 {
                return Err(CoreError::UnexpectedStructure("Core unavailable".into()));
            }
            Ok(Some(GetRawTransactionResult {
                in_active_chain: true,
                hex: serialize(&transaction),
                txid: transaction.txid(),
                size: 0,
                version: transaction.version as u32,
                tx_type: 8,
                locktime: transaction.lock_time,
                vin: vec![],
                vout: vec![],
                extra_payload_size: None,
                extra_payload: None,
                blockhash: None,
                confirmations: Some(1),
                time: Some(0),
                blocktime: Some(0),
                height: Some(0),
                instantlock: false,
                instantlock_internal: false,
                chainlock: true,
            }))
        });
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    p.check_tx_proof_verifier
        .evict_split_admission(raw.id(), VERSION.protocol_version);
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
    let tag = Bytes32::new(hash_double(&decode(&raw).signed_part));
    let script = |proof: AssetLockProof| {
        let AssetLockProof::Instant(proof) = proof else {
            panic!("expected an instant fixture")
        };
        proof.output().unwrap().script_pubkey.0.clone()
    };
    let original = script(instant);
    let changed = script(asset_lock(914).0);
    let balance = dash_to_credits!(0.99);
    for (key_script, remaining, tags, code) in [
        (original.clone(), balance, vec![], 0),
        (changed, balance, vec![], 20009),
        (original.clone(), balance, vec![tag], 10531),
        (original, 0, vec![tag], 10504),
    ] {
        let value =
            AssetLockValue::new(dash_to_credits!(1.0), key_script, remaining, tags, VERSION)
                .unwrap();
        p.drive
            .apply_drive_operations(
                vec![DriveOperation::SystemOperation(
                    SystemOperationType::AddUsedAssetLock {
                        asset_lock_outpoint: Bytes36::new(outpoint.into()),
                        asset_lock_value: value,
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                VERSION,
            )
            .unwrap();
        let rechecked = check(&p, &raw, Recheck, VERSION);
        assert_eq!(rechecked.code, code);
        assert_eq!(rechecked.gas_wanted, 0);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn should_check_tx_an_asset_lock_shield_and_refuse_a_bad_proof_without_consuming_the_lock() {
    let p = platform();
    let (proof, key) = asset_lock(912);
    let raw = build_split_shield_from_asset_lock_transition(
        &test_orchard_recipient(),
        dash_to_credits!(0.9),
        proof,
        &key.try_into().unwrap(),
        &TestOrchardProver,
        [0; 36],
        None,
        Some(create_output_address_for(91, VERSION)),
        0,
        VERSION,
    )
    .unwrap();
    let bad = sign_lock(signed_bad_proof(decode(&raw).transition), 912);
    let bad = RawStateTransition::split(&bad, None, VERSION).unwrap();
    let response = check(&p, &bad, FirstTimeCheck, VERSION);
    assert_eq!(response.code, 40902);
    unpaid(response);
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    let _capacity = p.check_tx_proof_verifier.try_acquire(usize::MAX).unwrap();
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
}

#[tokio::test]
async fn should_check_tx_an_address_shield_and_refuse_a_mismatched_signature() {
    let mut p = platform();
    let addresses = Addresses::funded(&mut p);
    let address = addresses.p2pkh;
    let raw = build_split_shield_transition(
        &test_orchard_recipient(),
        dash_to_credits!(0.01),
        BTreeMap::from([(address, (1, dash_to_credits!(0.1)))]),
        &BTreeMap::from([(address, AddressInput::P2pkh(()))]),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)].into(),
        &addresses.signer,
        0,
        &TestOrchardProver,
        [0; 36],
        None,
        VERSION,
    )
    .await
    .unwrap();
    let bad = with_tampered_witness(decode(&raw).transition);
    let bad = RawStateTransition::split(&bad, None, VERSION).unwrap();
    unpaid(check(&p, &bad, FirstTimeCheck, VERSION));
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    let _capacity = p.check_tx_proof_verifier.try_acquire(usize::MAX).unwrap();
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
}

#[test]
fn should_commit_shield_from_asset_lock_with_the_signed_part_tag_and_transaction_hash_fee() {
    let amount = dash_to_credits!(0.9);
    for surplus in [None, Some(create_output_address_for(91, VERSION))] {
        let platforms = [platform(), platform()];
        let (proof, key) = asset_lock(912);
        let outpoint = Bytes36::new(proof.out_point().unwrap().into());
        let (complete, pruned) = mixed_pair(
            build_split_shield_from_asset_lock_transition(
                &test_orchard_recipient(),
                amount,
                proof,
                &key.try_into().unwrap(),
                &TestOrchardProver,
                [0; 36],
                None,
                surplus,
                0,
                VERSION,
            )
            .unwrap(),
        );
        let tag = Bytes32::new(hash_double(&complete.signed_part));
        assert_eq!(input(&complete).signable_bytes_hash(), Some(tag));
        assert_ne!(
            tag,
            Bytes32::new(hash_double(complete.transition.signable_bytes().unwrap()))
        );
        assert_bad_signature(&platforms[0], &complete);
        assert_bad_bundle(&platforms[0], &invalid_binding(&complete));
        if surplus.is_none() {
            let bad = sign_lock(signed_bad_proof(complete.transition.clone()), 912);
            assert_bad_proof(&platforms[0], &pair(&bad).0);
        }
        let lock = |p: &Platform| {
            p.drive
                .fetch_asset_lock_outpoint_info(&outpoint, None, &VERSION.drive)
                .unwrap()
        };
        assert_matches!(lock(&platforms[0]), StoredAssetLockInfo::NotPresent);
        commit_asset_lock(&platforms, &complete, &pruned, amount, surplus, outpoint);
    }
}

#[test]
fn should_commit_split_shield_from_asset_lock_after_a_paid_legacy_bundle_failure() {
    let platforms = [platform(), platform()];
    let amount = dash_to_credits!(0.01);
    let surplus = Some(create_output_address_for(92, VERSION));
    let (proof, key) = asset_lock(913);
    let outpoint = Bytes36::new(proof.out_point().unwrap().into());
    let (complete, pruned) = mixed_pair(
        build_split_shield_from_asset_lock_transition(
            &test_orchard_recipient(),
            amount,
            proof,
            key.as_slice().try_into().unwrap(),
            &TestOrchardProver,
            [0; 36],
            None,
            surplus,
            0,
            VERSION,
        )
        .unwrap(),
    );
    let mut legacy = invalid_binding(&complete).transition;
    let bytes = legacy.signable_bytes().unwrap();
    legacy.set_signature(signer::sign(&bytes, &key).unwrap().to_vec().into());
    let legacy_tag = Bytes32::new(hash_double(&bytes));
    assert_ne!(Some(legacy_tag), input(&complete).signable_bytes_hash());
    let tx_bytes = legacy.serialize_to_bytes().unwrap().len() as u64;
    let legacy_input =
        ExecutionInput::from_legacy_form(&legacy, tx_bytes, &TEST_PLATFORM_V7).unwrap();
    let results = platforms.each_ref().map(|p| {
        let result = apply_checked(
            p,
            &legacy_input,
            &legacy,
            false,
            |event, errors| {
                assert!(matches!(
                    event,
                    ExecutionEvent::PaidFromAssetLockWithoutIdentity { .. }
                ));
                assert_matches!(
                    errors,
                    [ConsensusError::StateError(
                        StateError::InvalidShieldedProofError(_)
                    )]
                );
            },
            &TEST_PLATFORM_V7,
        )
        .unwrap();
        let StoredAssetLockInfo::PartiallyConsumed(lock) = p
            .drive
            .fetch_asset_lock_outpoint_info(&outpoint, None, &TEST_PLATFORM_V7.drive)
            .unwrap()
        else {
            panic!("expected the penalty to consume part of the lock")
        };
        assert_eq!(lock.used_tags_ref(), &[legacy_tag]);
        assert_eq!(
            lock.initial_credit_value() - lock.remaining_credit_value(),
            result.1.total_base_fee()
        );
        assert_eq!(pool(p), 0);
        result
    });
    assert_eq!(results[0], results[1]);
    commit_asset_lock(&platforms, &complete, &pruned, amount, surplus, outpoint);
}

fn commit_asset_lock(
    platforms: &[Platform; 2],
    complete: &SplitStateTransitionV0,
    pruned: &SplitStateTransitionV0,
    amount: u64,
    surplus: Option<PlatformAddress>,
    outpoint: Bytes36,
) {
    let tag = Bytes32::new(hash_double(&complete.signed_part));
    assert_eq!(input(complete).signable_bytes_hash(), Some(tag));
    assert_eq!(input(pruned).signable_bytes_hash(), Some(tag));
    // A fully consumed lock only stores its spent marker. Inspect the tag
    // on the replay action before conversion to Drive operations.
    let p = &platforms[1];
    let state = state_at(p, VERSION.protocol_version);
    let platform_ref = PlatformRef {
        drive: &p.drive,
        state: &state,
        config: &p.config,
        core_rpc: &p.core_rpc,
    };
    let result = transform_shield_from_asset_lock_into_action(
        ShieldFromAssetLockToTransform::ExecutionInput {
            execution_input: &input(pruned),
            authorization: &WitnessOmitted,
        },
        &platform_ref,
        ValidationMode::Validator,
        &mut StateTransitionExecutionContext::default_for_platform_version(VERSION).unwrap(),
        None,
        None,
    )
    .unwrap();
    let StateTransitionAction::ShieldFromAssetLockAction(action) = result.into_data().unwrap()
    else {
        panic!("expected a shield action")
    };
    assert_eq!(action.signable_bytes_hasher(), &tag.0);
    assert_eq!(action.surplus_output(), &surplus);
    assert_eq!(action.surplus_amount() > 0, surplus.is_some());
    let fees = commit_mixed(platforms, complete, pruned, true, VERSION);
    for p in platforms {
        if let Some(address) = surplus {
            assert_eq!(
                p.drive
                    .fetch_balance_and_nonce(&address, None, VERSION)
                    .unwrap()
                    .unwrap()
                    .1,
                action.surplus_amount() - fees.archive_fee
            );
        }
        assert_eq!(pool(p), amount);
        assert_matches!(
            p.drive
                .fetch_asset_lock_outpoint_info(&outpoint, None, &VERSION.drive)
                .unwrap(),
            StoredAssetLockInfo::FullyConsumed
        );
    }
}

async fn identity_pair(
    owner: &Sender,
    amount: u64,
    increase: u16,
    version: &PlatformVersion,
) -> (SplitStateTransitionV0, SplitStateTransitionV0) {
    mixed_pair(
        build_split_shield_from_identity_transition(
            &owner.identity,
            &test_orchard_recipient(),
            amount,
            1,
            &owner.signer,
            Some(&owner.transfer_key),
            increase,
            &TestOrchardProver,
            [0; 36],
            None,
            version,
        )
        .await
        .unwrap(),
    )
}

fn check_identity_binding(complete: &SplitStateTransitionV0, key: &IdentityPublicKey) {
    let normalized = input(complete);
    let accepts = |transition: &StateTransition| {
        SplitStateTransitionAuthorization::new(complete, VERSION)
            .authorize_identity_signature(transition, key, VERSION)
            .unwrap()
            .is_valid()
    };
    assert!(accepts(normalized.state_transition()));
    let refused = |mutate: fn(&mut ShieldFromIdentityTransitionV0)| {
        let mut other = normalized.state_transition().clone();
        let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) = &mut other
        else {
            panic!()
        };
        mutate(st);
        !accepts(&other)
    };
    assert!(refused(|st| st.amount += 1));
    assert!(refused(|st| st.nonce += 1));
    assert!(refused(|st| st.user_fee_increase += 1));
    assert!(refused(|st| st.anchor[0] ^= 1));
    assert!(refused(|st| st.actions[0].cmx[0] ^= 1));
    assert!(refused(|st| st.identity_id = Identifier::new([7; 32])));
}

#[tokio::test]
async fn should_check_tx_refuse_a_signed_bad_proof_without_charging_the_owner() {
    let mut p = platform();
    let owner = sender(&mut p, 919, dash_to_credits!(5.0));
    let (complete, _) = identity_pair(&owner, dash_to_credits!(0.01), 0, VERSION).await;
    let honest = RawStateTransition::split(
        &complete.transition,
        Some(owner.transfer_key.key_type()),
        VERSION,
    )
    .unwrap();
    let bad = sign(
        signed_bad_proof(complete.transition),
        &owner.signer,
        &owner.transfer_key,
    )
    .await;
    let raw =
        RawStateTransition::split(&bad, Some(owner.transfer_key.key_type()), VERSION).unwrap();
    let before = SignedBundles::verification_counts();
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
    assert_eq!(SignedBundles::verification_counts(), before);
    let admitted = p
        .check_tx_proof_verifier
        .admitted_keys(raw.id(), VERSION.protocol_version);
    let result = check(&p, &raw, FirstTimeCheck, VERSION);
    assert_eq!(result.code, 40902);
    assert!(admitted.is_none());
    assert_eq!(SignedBundles::verification_counts().1, before.1 + 1);
    unpaid(result);
    assert!(p
        .check_tx_proof_verifier
        .admitted_keys(raw.id(), VERSION.protocol_version)
        .is_none());
    assert!(p
        .check_tx_proof_verifier
        .try_acquire_identity_nonce(
            owner.identity.id().to_buffer(),
            None,
            1,
            raw.id(),
            1,
            VERSION.protocol_version,
        )
        .is_err());
    assert_eq!(nonce(&p, owner.identity.id()), 0);
    // The signed failure holds the same replay key even for a different pair.
    assert_ne!(honest.id(), raw.id());
    assert!(matches!(
        p.check_tx(
            CheckTxInput::Pair(&honest),
            FirstTimeCheck,
            &PlatformRef {
                drive: &p.drive,
                state: &p.state.load(),
                config: &p.config,
                core_rpc: &p.core_rpc,
            },
            VERSION,
        ),
        Err(Error::Execution(
            ExecutionError::CheckTxProofVerificationBusy
        ))
    ));
}

#[tokio::test]
async fn should_authorize_shield_from_identity_before_a_paid_nullifier_refusal() {
    let amount = dash_to_credits!(0.01);
    let initial = dash_to_credits!(5.0);
    let mut platforms = [platform(), platform()];
    let [owner, _] = platforms.each_mut().map(|p| sender(p, 919, initial));
    let id = owner.identity.id();
    let balance = |p: &Platform| {
        p.drive
            .fetch_identity_balance(id.to_buffer(), None, VERSION)
            .unwrap()
            .unwrap()
    };
    let (complete, pruned) = identity_pair(&owner, amount, 0, VERSION).await;
    check_identity_binding(&complete, &owner.transfer_key);
    let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) =
        &complete.transition
    else {
        panic!()
    };
    let bad = sign(
        signed_bad_proof(complete.transition.clone()),
        &owner.signer,
        &owner.transfer_key,
    )
    .await;
    let (bad, _) = pair(&bad);
    let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(invalid)) =
        &bad.transition
    else {
        panic!()
    };
    let mut spent = [platform(), platform()];
    for p in &mut spent {
        sender(p, 919, initial);
        insert_nullifier_into_state(p, &st.actions[0].nullifier);
        insert_nullifier_into_state(p, &invalid.actions[0].nullifier);
    }
    for (pair, success) in [(&platforms, true), (&spent, false)] {
        assert_bad_signature(&pair[0], &complete);
        assert_bad_bundle(&pair[0], &invalid_binding(&complete));
        assert_bad_proof(&pair[0], &bad);
        assert_eq!(nonce(&pair[0], id), 0);
        assert_eq!(balance(&pair[0]), initial);
        let fee = commit_mixed(pair, &complete, &pruned, success, VERSION);
        for p in pair {
            assert_eq!(nonce(p, id), 1);
            let deposited = if success { amount } else { 0 };
            assert_eq!(pool(p), deposited);
            assert_eq!(balance(p), initial - deposited - fee.total_base_fee());
        }
    }
}

#[tokio::test]
async fn should_charge_for_an_authorized_shield_from_identity_with_duplicate_nullifiers() {
    let mut platforms = [platform(), platform()];
    let [owner, _] = platforms
        .each_mut()
        .map(|p| sender(p, 920, dash_to_credits!(5.0)));
    let (template, _) = identity_pair(&owner, dash_to_credits!(0.01), 0, VERSION).await;
    let duplicate = sign(
        with_bundle(template.transition, BundleFixture::RepeatedNullifier),
        &owner.signer,
        &owner.transfer_key,
    )
    .await;
    let (complete, pruned) =
        mixed_pair(RawStateTransition::split(&duplicate, None, VERSION).unwrap());
    let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) =
        &complete.transition
    else {
        panic!()
    };
    assert_eq!(st.actions[0].nullifier, st.actions[1].nullifier);
    let charged = commit_mixed(&platforms, &complete, &pruned, false, VERSION);
    for p in &platforms {
        assert_eq!(pool(p), 0);
        assert_eq!(nonce(p, owner.identity.id()), 1);
        assert_eq!(
            p.drive
                .fetch_identity_balance(owner.identity.id().to_buffer(), None, VERSION)
                .unwrap()
                .unwrap(),
            dash_to_credits!(5.0) - charged.total_base_fee()
        );
    }
}

#[tokio::test]
async fn should_charge_shield_from_identity_at_the_balance_floor_and_apply_the_fee_increase() {
    let amount = dash_to_credits!(0.01);
    let initial = dash_to_credits!(5.0);
    let mut processing = Vec::new();
    for increase in [0, 100] {
        let mut success = [platform(), platform()];
        let [owner, _] = success.each_mut().map(|p| sender(p, 921, initial));
        let (complete, pruned) = identity_pair(&owner, amount, increase, VERSION).await;
        let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(st)) =
            &complete.transition
        else {
            panic!()
        };
        let verification = compute_shielded_verification_fee(st.actions.len(), VERSION).unwrap();
        let floor = amount
            + min_fee_with_user_fee_increase(
                compute_shielded_identity_balance_write_fee(st.actions.len(), VERSION).unwrap(),
                increase,
                VERSION,
            )
            .unwrap();
        let mut spent = [platform(), platform()];
        for p in &mut spent {
            sender(p, 921, floor);
            insert_nullifier_into_state(p, &st.actions[0].nullifier);
        }
        let paid = commit_mixed(&spent, &complete, &pruned, false, VERSION);
        for p in &spent {
            assert_eq!(nonce(p, owner.identity.id()), 1);
            assert_eq!(pool(p), 0);
            assert_eq!(
                p.drive
                    .fetch_identity_balance(owner.identity.id().to_buffer(), None, VERSION)
                    .unwrap()
                    .unwrap(),
                floor - paid.total_base_fee()
            );
        }
        let completed = commit_mixed(&success, &complete, &pruned, true, VERSION);
        processing.push((paid.processing_fee, completed.processing_fee, verification));
    }
    // Settlement applies the increase to validation operations, then adds
    // fixed fees. Only the refusal's compute charge is multiplied.
    let (refusal, success, verification) = processing[0];
    assert!(refusal >= verification);
    assert_eq!(processing[1].0, 2 * refusal);
    assert_eq!(processing[1].1, 2 * (success - verification) + verification);
}

#[tokio::test]
async fn should_only_meter_reads_on_legacy_shield_from_identity_nullifier_refusal() {
    let mut p = platform();
    let owner = sender(&mut p, 922, dash_to_credits!(5.0));
    let legacy = build_shield_from_identity_transition(
        &owner.identity,
        &test_orchard_recipient(),
        dash_to_credits!(0.01),
        1,
        &owner.signer,
        Some(&owner.transfer_key),
        0,
        &TestOrchardProver,
        [0; 36],
        None,
        &PLATFORM_V16,
    )
    .await
    .unwrap();
    let StateTransition::ShieldFromIdentity(transition) = &legacy else {
        panic!()
    };
    let ShieldFromIdentityTransition::V0(st) = transition;
    insert_nullifier_into_state(&mut p, &st.actions[0].nullifier);
    for version in [&TEST_PLATFORM_V9, &TEST_PLATFORM_V7] {
        let state = state_at(&p, version.protocol_version);
        let platform_ref = PlatformRef {
            drive: &p.drive,
            state: &state,
            config: &p.config,
            core_rpc: &p.core_rpc,
        };
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
        let result = transform_shield_from_identity_into_action(
            ShieldFromIdentityToTransform::LegacyForm(transition),
            &platform_ref,
            &BlockInfo::default(),
            &mut context,
            None,
            None,
        )
        .unwrap();
        assert_matches!(
            result.data,
            Some(StateTransitionAction::BumpIdentityNonceAction(_))
        );
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::NullifierAlreadySpentError(_)
            )]
        );
        let verification = compute_shielded_verification_fee(st.actions.len(), version).unwrap();
        assert_matches!(context.operations_slice(), [ValidationOperation::PrecalculatedOperation(reads)]
            if reads.processing_fee > 0 && reads.processing_fee < verification);
    }
}

#[tokio::test]
async fn should_commit_shield_with_reduced_script_bound_and_all_address_witness_forms() {
    let mut platforms = [platform(), platform()];
    let [mut addresses, _] = platforms.each_mut().map(Addresses::funded);
    let PlatformAddress::P2pqsh(hash) = addresses.p2pqsh else {
        panic!()
    };
    let entry = &addresses.signer.p2pqsh_entries[&hash];
    let keys = entry
        .keys
        .iter()
        .map(|(ty, private)| {
            let public = AddressKeySet::public_key_from_private_key(*ty, private).unwrap();
            AddressKeySetKey {
                key_type: *ty,
                key_hash: AddressKeySet::key_hash(*ty, &public).unwrap(),
            }
        })
        .collect();
    let pq = |address, form| AddressInput::P2pqkh {
        key: addresses.signer.p2pqkh_public_key(&address),
        form,
        signer: (),
    };
    let store = addresses.p2pqkh_to_store;
    let choices = BTreeMap::from([
        (addresses.p2pkh, AddressInput::P2pkh(())),
        (
            addresses.p2sh[0],
            script_input(&addresses, addresses.p2sh[0], 2),
        ),
        (
            addresses.p2pqkh,
            pq(addresses.p2pqkh, P2pqkhWitnessForm::CarriesPublicKey),
        ),
        (store, pq(store, P2pqkhWitnessForm::CarriesPublicKeyToStore)),
        (
            addresses.p2pqsh,
            AddressInput::P2pqsh {
                set: AddressKeySet::new(entry.threshold, keys, VERSION).unwrap(),
                signers: entry.signers.iter().map(|index| (*index, ())).collect(),
            },
        ),
    ]);
    let stored = BTreeMap::from([(store, pq(store, P2pqkhWitnessForm::UsesStoredPublicKey))]);
    let amount = dash_to_credits!(0.01);
    for (nonce, signing) in [(1, choices), (2, stored)] {
        if nonce == 2 {
            addresses
                .signer
                .set_p2pqkh_witness_form(&store, P2pqkhWitnessForm::UsesStoredPublicKey);
        }
        let inputs = signing
            .keys()
            .map(|address| (*address, (nonce, dash_to_credits!(0.1))))
            .collect();
        let (complete, pruned) = mixed_pair(
            build_split_shield_transition(
                &test_orchard_recipient(),
                amount,
                inputs,
                &signing,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)].into(),
                &addresses.signer,
                0,
                &TestOrchardProver,
                [0; 36],
                None,
                VERSION,
            )
            .await
            .unwrap(),
        );
        let mut bad = copy_pair(&complete);
        bad.transition = with_tampered_witness(bad.transition);
        assert_matches!(
            assert_unpaid(&platforms[0], &bad),
            ConsensusError::SignatureError(_)
        );
        assert_bad_bundle(&platforms[0], &invalid_binding(&complete));
        if nonce == 1 {
            assert!(input(&complete)
                .address_input_declarations()
                .contains(&AddressInputDeclaration::P2sh { checks: 2 }));
            let mut changed = copy_pair(&complete);
            let slot = changed
                .slots
                .iter_mut()
                .find(|slot| matches!(slot, SlotDeclaration::Address(AddressSlot::P2sh { .. })))
                .unwrap();
            *slot = SlotDeclaration::Address(AddressSlot::P2sh { checks: 3 });
            assert!(!SplitStateTransitionAuthorization::new(&changed, VERSION)
                .authorize_shielded_bundles(input(&complete).state_transition(), VERSION)
                .unwrap()
                .is_valid());
            let StateTransition::Shield(ShieldTransition::V0(st)) = &complete.transition else {
                panic!()
            };
            // Replay still enforces duplicate detection without an Orchard witness.
            let mut duplicate = copy_pair(&pruned);
            let StateTransition::Shield(ShieldTransition::V0(repeated)) = &mut duplicate.transition
            else {
                panic!()
            };
            repeated.actions[1].nullifier = repeated.actions[0].nullifier;
            assert_matches!(
                apply(&platforms[0], &duplicate, &WitnessOmitted, true, VERSION),
                Err(ConsensusError::StateError(
                    StateError::NullifierAlreadySpentError(_)
                ))
            );
            let mut spent = platform();
            Addresses::funded(&mut spent);
            insert_nullifier_into_state(&spent, &st.actions[0].nullifier);
            assert_matches!(
                assert_unpaid(&spent, &complete),
                ConsensusError::StateError(StateError::NullifierAlreadySpentError(_))
            );
        } else {
            let bad = signed_bad_proof(complete.transition.clone())
                .sign_address_inputs_external_split(&signing, &addresses.signer, VERSION)
                .await
                .unwrap()
                .into_raw(VERSION)
                .unwrap();
            assert_bad_proof(&platforms[0], &decode(&bad));
        }
        commit_mixed(&platforms, &complete, &pruned, true, VERSION);
        assert_eq!(pool(&platforms[0]), amount * u64::from(nonce));
    }
}
