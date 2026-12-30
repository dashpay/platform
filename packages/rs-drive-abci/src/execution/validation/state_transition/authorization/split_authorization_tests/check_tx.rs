use super::super::check_tx::IDENTITY_CHECKS;
use super::super::CheckTxAuthorization;
use super::addresses::sign_inputs;
use super::*;
use crate::abci::check_tx;
use crate::execution::check_tx::{CheckTxInput, CheckTxResult};
use crate::execution::check_tx::CheckTxLevel::{self, FirstTimeCheck, Recheck};
use crate::execution::validation::state_transition::processor::v1::address_witness_and_proof_tests::{
    transfer as address_transfer, with_tampered_witness, Addresses,
};
use crate::execution::validation::state_transition::processor::v1::tests::{
    address_funding,
    archive_settlement::{padded_lock, record_lock},
};
use crate::execution::validation::state_transition::test_helpers::{
    create_output_address_for, create_p2pqkh_address, insert_nullifier_into_state,
    test_orchard_recipient, TestOrchardProver,
};
use crate::execution::validation::state_transition::shielded_common::SignedBundles;
use crate::platform_types::check_tx_proof_verifier::IdentityProofVerification;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use dpp::address_funds::AddressFundsFeeStrategyStep::{DeductFromInput, ReduceOutput};
use dpp::address_funds::P2pqkhWitnessForm;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::signature::IdentityNotFoundError;
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::identity::IdentityV0;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::builder::build_split_shield_from_identity_transition;
use dpp::state_transition::address_funding_from_asset_lock_transition::{
    methods::AddressFundingFromAssetLockTransitionMethodsV0,
    v0::AddressFundingFromAssetLockTransitionV0, AddressFundingFromAssetLockTransition,
};
use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
use dpp::util::hash::hash_single;
use dpp::version::mocks::v7_test::TEST_PLATFORM_V7;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tenderdash_abci::proto::abci::{RequestCheckTx, ResponseCheckTx};
use tenderdash_abci::proto::types::{BlockParams, ConsensusParams};

pub(in crate::execution::validation::state_transition) fn check(
    p: &Platform,
    raw: &RawStateTransition,
    level: CheckTxLevel,
    version: &PlatformVersion,
) -> ResponseCheckTx {
    p.state.store(state_at(p, version.protocol_version).into());
    check_tx(
        &p.platform,
        &p.core_rpc,
        RequestCheckTx {
            tx: raw.transaction.clone(),
            witness: raw.witness.clone().unwrap_or_default(),
            r#type: level as i32,
        },
    )
    .unwrap()
}

pub(in crate::execution::validation::state_transition) fn unpaid(response: ResponseCheckTx) {
    assert_ne!(response.code, 0);
    assert_eq!(response.gas_wanted, 0);
}

pub(super) fn estimate(
    p: &Platform,
    raw: &RawStateTransition,
    level: CheckTxLevel,
) -> Result<CheckTxResult, Error> {
    let state = state_at(p, VERSION.protocol_version);
    let checked = p.check_tx(
        CheckTxInput::Pair(raw),
        level,
        &PlatformRef {
            drive: &p.drive,
            state: &state,
            config: &p.config,
            core_rpc: &p.core_rpc,
        },
        VERSION,
    )?;
    assert!(checked.is_valid(), "{:?}", checked.errors);
    Ok(checked.into_data()?)
}

async fn transfers(p: &mut Platform) -> (RawStateTransition, RawStateTransition, Identifier, u32) {
    let recipient = sender(p, 60, dash_to_credits!(1.0));
    transfers_to(p, recipient.identity.id()).await
}

/// A transfer to `recipient_id` in the legacy and in the split form, its sender's id and the id
/// of the key that signed it
async fn transfers_to(
    p: &mut Platform,
    recipient_id: Identifier,
) -> (RawStateTransition, RawStateTransition, Identifier, u32) {
    let owner = sender(p, 45, dash_to_credits!(1.0));
    let key = &owner.transfer_key;
    let st = transfer(
        owner.identity.id(),
        recipient_id,
        1_000_000,
        1,
        key.id(),
        &owner.signer,
        key,
    )
    .await;
    let legacy = RawStateTransition {
        transaction: st.serialize_to_bytes().unwrap(),
        witness: Some(vec![]),
    };
    let split = RawStateTransition::split(
        &sign(st, &owner.signer, key).await,
        Some(key.key_type()),
        VERSION,
    )
    .unwrap();
    (legacy, split, owner.identity.id(), key.id())
}

pub(in crate::execution::validation::state_transition) fn set_witness_limit(
    p: &Platform,
    max_witness_bytes: i64,
) {
    let tx = p.drive.grove.start_transaction();
    p.store_consensus_params(
        &ConsensusParams {
            block: Some(BlockParams {
                max_witness_bytes,
                ..Default::default()
            }),
            ..Default::default()
        },
        &tx,
        VERSION,
    )
    .unwrap();
    p.drive.grove.commit_transaction(tx).value.unwrap();
}

#[tokio::test]
async fn should_enforce_the_encoded_witness_entry_limit() {
    let mut p = platform();
    let (_, raw, ..) = transfers(&mut p).await;
    let len = raw.witness.as_ref().unwrap().len();
    let encoded = (1 + prost::length_delimiter_len(len) + len) as i64;
    set_witness_limit(&p, encoded);
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    set_witness_limit(&p, encoded - 1);
    for level in [FirstTimeCheck, Recheck] {
        let result = check(&p, &raw, level, VERSION);
        assert_eq!(result.code, 10602);
        unpaid(result);
    }
}

#[tokio::test]
async fn should_retry_the_same_pair_after_activation_and_pause() {
    let mut p = platform();
    let (legacy, split, ..) = transfers(&mut p).await;
    for version in [PlatformVersion::get(15).unwrap(), &TEST_PLATFORM_V7] {
        unpaid(check(&p, &split, FirstTimeCheck, version));
        assert_eq!(check(&p, &legacy, FirstTimeCheck, version).code, 0);
    }
    let enabled = VERSION.consensus.max_witness_bytes;
    for max_witness_bytes in [0, enabled, 0, enabled] {
        set_witness_limit(&p, max_witness_bytes);
        let admitted = p
            .check_tx_proof_verifier
            .admitted_keys(split.id(), VERSION.protocol_version)
            .is_some();
        for level in [FirstTimeCheck, Recheck] {
            let result = check(&p, &split, level, VERSION);
            if max_witness_bytes == 0 {
                assert_eq!(result.code, 10006);
                unpaid(result);
                assert_eq!(
                    p.check_tx_proof_verifier
                        .admitted_keys(split.id(), VERSION.protocol_version)
                        .is_some(),
                    admitted
                );
            } else {
                assert_eq!(result.code, 0);
            }
        }
        assert_eq!(check(&p, &legacy, FirstTimeCheck, VERSION).code, 0);
    }
}

#[tokio::test]
async fn should_refuse_malformed_pairs_and_oversize_without_fees() {
    let mut p = platform();
    let (mut legacy, split, ..) = transfers(&mut p).await;
    legacy.witness = split.witness.clone();
    unpaid(check(&p, &legacy, FirstTimeCheck, VERSION));
    let mut limited = TEST_PLATFORM_V8;
    limited.system_limits.max_witness_size = Some(split.witness.as_ref().unwrap().len() as u64 - 1);
    let state = state_at(&p, VERSION.protocol_version);
    let refused = p
        .check_tx(
            CheckTxInput::Pair(&split),
            FirstTimeCheck,
            &PlatformRef {
                drive: &p.drive,
                state: &state,
                config: &p.config,
                core_rpc: &p.core_rpc,
            },
            &limited,
        )
        .unwrap();
    assert_eq!(refused.errors[0].code(), 10602);
    let result = refused.data.unwrap();
    assert_eq!(result.gas_wanted, 0);
    assert!(result.fee_result.is_none());
    let mut unknown_kind = split.clone();
    // The body version precedes the transition tag after the envelope.
    assert_eq!(unknown_kind.transaction[35], 7);
    unknown_kind.transaction[35] = 30;
    unpaid(check(&p, &unknown_kind, FirstTimeCheck, VERSION));
    let mut zero_slots = split.clone();
    let count_offset = zero_slots.transaction.len() - 3;
    assert_eq!(zero_slots.transaction[count_offset], 1);
    zero_slots.transaction[count_offset] = 0;
    unpaid(check(&p, &zero_slots, FirstTimeCheck, VERSION));
    let mut copy = split.clone();
    copy.witness = None;
    unpaid(check(&p, &copy, FirstTimeCheck, VERSION));
    copy.witness = Some(vec![]);
    unpaid(check(&p, &copy, FirstTimeCheck, VERSION));
    assert_eq!(check(&p, &split, FirstTimeCheck, VERSION).code, 0);
    let mut bad = split.clone();
    bad.witness.as_mut().unwrap()[1] ^= 1;
    unpaid(check(&p, &bad, Recheck, VERSION));
    bad.transaction[2..34].copy_from_slice(&hash_single(bad.witness.as_ref().unwrap()));
    unpaid(check(&p, &bad, FirstTimeCheck, VERSION));
    legacy.witness = None;
    for mut raw in [legacy, split] {
        raw.transaction.resize(
            VERSION.system_limits.max_state_transition_size as usize + 1,
            0,
        );
        let response = check(&p, &raw, FirstTimeCheck, VERSION);
        assert_eq!(response.code, 10602);
        unpaid(response);
    }
}

#[tokio::test]
async fn should_recheck_an_ordinary_signing_key_after_disabling_it() {
    let mut p = platform();
    let (legacy, split, id, key) = transfers(&mut p).await;
    assert_eq!(check(&p, &legacy, FirstTimeCheck, VERSION).code, 0);
    assert_eq!(check(&p, &legacy, Recheck, VERSION).code, 0);
    assert_eq!(check(&p, &split, FirstTimeCheck, VERSION).code, 0);
    let before = IDENTITY_CHECKS.with(|checks| checks.get());
    assert!(before > 0);
    assert_eq!(check(&p, &split, Recheck, VERSION).code, 0);
    assert_eq!(IDENTITY_CHECKS.with(|checks| checks.get()), before);
    p.drive
        .disable_identity_keys(
            id.to_buffer(),
            vec![key],
            1,
            &BlockInfo::default(),
            true,
            None,
            VERSION,
        )
        .unwrap();
    for raw in [split, legacy] {
        let result = check(&p, &raw, Recheck, VERSION);
        assert_eq!(result.code, 20006);
        unpaid(result);
    }
}

/// Drive refuses either form of a transfer while its recipient does not exist, at both levels,
/// and admits the same bytes once it does: neither form's refusal is cached here. Tenderdash,
/// which these tests do not run, keeps its own cache of refused transactions.
#[tokio::test]
async fn should_refuse_either_form_of_a_transfer_until_its_recipient_exists() {
    let mut p = platform();
    let recipient_id = Identifier::new([0x22; 32]);
    let (legacy, split, ..) = transfers_to(&mut p, recipient_id).await;
    let missing = ConsensusError::from(IdentityNotFoundError::new(recipient_id)).code();
    for raw in [&legacy, &split] {
        for level in [FirstTimeCheck, Recheck] {
            let result = check(&p, raw, level, VERSION);
            assert_eq!(result.code, missing);
            unpaid(result);
        }
    }
    p.drive
        .add_new_identity(
            IdentityV0 {
                id: recipient_id,
                public_keys: BTreeMap::new(),
                balance: 0,
                revision: 0,
            }
            .into(),
            false,
            &BlockInfo::default(),
            true,
            None,
            VERSION,
        )
        .unwrap();
    for raw in [&legacy, &split] {
        for level in [FirstTimeCheck, Recheck] {
            assert_eq!(check(&p, raw, level, VERSION).code, 0);
        }
    }
}

#[tokio::test]
async fn should_verify_again_if_the_material_at_the_same_key_id_changes() {
    let mut p = platform();
    let (_, raw, _, key_id) = transfers(&mut p).await;
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    let admitted = p
        .check_tx_proof_verifier
        .admitted_keys(raw.id(), VERSION.protocol_version);
    assert!(admitted.is_some());
    let split = decode(&raw);
    let (other, _) = identity_with_keys(91, KeyType::ECDSA_SECP256K1);
    let different = other.get_public_key_by_id(key_id).unwrap();
    let before = IDENTITY_CHECKS.with(|checks| checks.get());
    let checked = CheckTxAuthorization::new(&split, admitted, Recheck, VERSION)
        .authorize_identity_signature(input(&split).state_transition(), different, VERSION)
        .unwrap();
    assert!(!checked.is_valid());
    assert_eq!(IDENTITY_CHECKS.with(|checks| checks.get()), before + 1);
}

async fn identity_shield(p: &mut Platform) -> (RawStateTransition, [u8; 32]) {
    let owner = sender(p, 921, dash_to_credits!(5.0));
    let raw = build_split_shield_from_identity_transition(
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
        VERSION,
    )
    .await
    .unwrap();
    (raw, owner.identity.id().to_buffer())
}

#[tokio::test]
async fn should_reserve_a_cached_split_pair_without_proof_capacity() {
    let mut p = platform();
    let (raw, key) = identity_shield(&mut p).await;
    let verifier = &p.check_tx_proof_verifier;
    let version = VERSION.protocol_version;
    let assert_busy = || {
        assert_matches!(
            estimate(&p, &raw, FirstTimeCheck),
            Err(Error::Execution(
                ExecutionError::CheckTxProofVerificationBusy
            ))
        )
    };
    let capacity = verifier.try_acquire(usize::MAX).unwrap();
    assert_busy();
    drop(capacity);
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    assert!(verifier.admitted_keys(raw.id(), version).is_some());
    let before = SignedBundles::verification_counts();
    let capacity = verifier.try_acquire(usize::MAX).unwrap();
    verifier.set_split_expiry(key, 1, Instant::now());
    estimate(&p, &raw, FirstTimeCheck).unwrap();
    assert!(verifier.renew_verified_split(key, 1, raw.id(), version));
    verifier.release_split(key, 1, raw.id(), version);
    estimate(&p, &raw, FirstTimeCheck).unwrap();
    assert!(verifier.renew_verified_split(key, 1, raw.id(), version));
    assert_eq!(SignedBundles::verification_counts(), before);
    drop(capacity);

    let other = [42; 32];
    verifier.release_split(key, 1, raw.id(), version);
    for verified in [true, false] {
        let IdentityProofVerification::Required(permit) = verifier
            .try_acquire_split_identity_nonce(key, None, 1, other, Some(1), version)
            .unwrap()
        else {
            panic!("expected a free nonce")
        };
        assert_busy();
        if verified {
            permit.mark_verified();
        }
        drop(permit);
        assert_busy();
        verifier.release_split(key, 1, other, version);
    }
}

#[tokio::test]
async fn should_recheck_evicted_shield_and_release_its_reservation_on_internal_error() {
    let mut p = platform();
    let (raw, key) = identity_shield(&mut p).await;
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    let verifier = &p.check_tx_proof_verifier;
    let version = VERSION.protocol_version;
    let reservation = || verifier.try_acquire_identity_nonce(key, None, 1, raw.id(), 1, version);
    assert!(matches!(
        reservation(),
        Ok(IdentityProofVerification::Cached)
    ));
    verifier.evict_split_admission(raw.id(), version);
    // A surviving nonce reservation alone cannot skip a pending proof.
    let capacity = verifier.try_acquire(usize::MAX).unwrap();
    assert_matches!(
        estimate(&p, &raw, FirstTimeCheck),
        Err(Error::Execution(
            ExecutionError::CheckTxProofVerificationBusy
        ))
    );
    let shortened = Instant::now() + Duration::from_secs(60);
    verifier.set_split_expiry(key, 1, shortened);
    let before = SignedBundles::verification_counts();
    let identity_checks = IDENTITY_CHECKS.get();
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
    assert_eq!(IDENTITY_CHECKS.get(), identity_checks + 1);
    assert!(verifier.admitted_keys(raw.id(), version).is_none());

    let expired = Instant::now();
    assert!(verifier.set_split_expiry(key, 1, expired) > shortened);
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
    drop(capacity);
    assert_eq!(verifier.set_split_expiry(key, 1, expired), expired);
    assert!(verifier.admitted_keys(raw.id(), version).is_none());
    assert_eq!(SignedBundles::verification_counts(), before);

    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    assert_eq!(SignedBundles::verification_counts().1, before.1 + 1);
    let tx = p.drive.grove.start_transaction();
    p.store_consensus_params(&ConsensusParams::default(), &tx, VERSION)
        .unwrap();
    p.drive.grove.commit_transaction(tx).value.unwrap();
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 13);
    assert!(matches!(
        reservation(),
        Ok(IdentityProofVerification::Required(_))
    ));
}

#[tokio::test]
async fn should_not_reserve_the_honest_nonce_for_a_mutated_bundle_signature() {
    let mut p = platform();
    let owner = sender(&mut p, 919, dash_to_credits!(5.0));
    let honest = build_split_shield_from_identity_transition(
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
        VERSION,
    )
    .await
    .unwrap();
    unpaid(check(&p, &honest, FirstTimeCheck, &TEST_PLATFORM_V7));
    let mut copy = honest.clone();
    let witness = copy.witness.as_mut().unwrap();
    *witness.last_mut().unwrap() ^= 1;
    copy.transaction[2..34].copy_from_slice(&hash_single(witness));
    let changed = decode(&copy);
    assert_ne!(copy.id(), honest.id());
    assert_eq!(changed.signed_part, decode(&honest).signed_part);
    assert!(SplitStateTransitionAuthorization::new(&changed, VERSION)
        .authorize_identity_signature(
            input(&changed).state_transition(),
            &owner.transfer_key,
            VERSION
        )
        .unwrap()
        .is_valid());
    // A bad signature must fail even when no proof permit is free.
    let occupied = p.check_tx_proof_verifier.try_acquire(usize::MAX).unwrap();
    let refusal = check(&p, &copy, FirstTimeCheck, VERSION);
    drop(occupied);
    assert_eq!(refusal.code, 40902);
    unpaid(refusal);
    unpaid(check(&p, &copy, FirstTimeCheck, VERSION));
    assert!(p
        .check_tx_proof_verifier
        .admitted_keys(copy.id(), VERSION.protocol_version)
        .is_none());
    assert_eq!(check(&p, &honest, FirstTimeCheck, VERSION).code, 0);
    let occupied = p.check_tx_proof_verifier.try_acquire(usize::MAX).unwrap();
    for level in [Recheck, FirstTimeCheck] {
        assert_eq!(check(&p, &honest, level, VERSION).code, 0);
    }
    let StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(t)) =
        decode(&honest).transition
    else {
        panic!("expected a shield from identity")
    };
    insert_nullifier_into_state(&p, &t.actions[0].nullifier);
    unpaid(check(&p, &honest, Recheck, VERSION));
    drop(occupied);
    let replacement = build_split_shield_from_identity_transition(
        &owner.identity,
        &test_orchard_recipient(),
        dash_to_credits!(0.02),
        1,
        &owner.signer,
        Some(&owner.transfer_key),
        0,
        &TestOrchardProver,
        [0; 36],
        None,
        VERSION,
    )
    .await
    .unwrap();
    assert_eq!(check(&p, &replacement, FirstTimeCheck, VERSION).code, 0);
}

#[tokio::test]
async fn should_bill_declared_script_bytes_on_check_tx_and_recheck() {
    let mut p = platform();
    let addresses = Addresses::funded(&mut p);
    let st = address_transfer(&addresses.signer, addresses.p2sh[0], 1).await;
    let raw = RawStateTransition::split(&sign_inputs(st, &addresses).await, None, VERSION).unwrap();
    // The scheduled script allowance exceeds this particular witness.
    assert!(raw.witness.as_ref().unwrap().len() < 1_671);
    let expected = 6_750 * raw.transaction.len() as u64 + 844 * 1_671;
    for level in [FirstTimeCheck, Recheck] {
        let result = estimate(&p, &raw, level).unwrap();
        let fee = result.fee_result.unwrap();
        assert_eq!(fee.archive_fee, expected);
        assert_eq!(
            result.gas_wanted,
            fee.processing_fee + fee.storage_fee + expected
        );
    }
}

#[tokio::test]
async fn should_check_address_witnesses_and_recheck_the_input_after_a_spend() {
    let mut p = platform();
    let mut addresses = Addresses::funded(&mut p);
    let stored = addresses.p2pqkh_to_store;
    for (address, nonce) in [
        (addresses.p2pkh, 1),
        (addresses.p2sh[0], 1),
        (addresses.p2pqkh, 1),
        (addresses.p2pqsh, 1),
        (stored, 1),
        (stored, 2),
    ] {
        if nonce == 2 {
            addresses
                .signer
                .set_p2pqkh_witness_form(&stored, P2pqkhWitnessForm::UsesStoredPublicKey);
        }
        let st = sign_inputs(
            address_transfer(&addresses.signer, address, nonce).await,
            &addresses,
        )
        .await;
        let bad =
            RawStateTransition::split(&with_tampered_witness(st.clone()), None, VERSION).unwrap();
        unpaid(check(&p, &bad, FirstTimeCheck, VERSION));
        let raw = RawStateTransition::split(&st, None, VERSION).unwrap();
        assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
        assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
        let split = decode(&raw);
        apply(
            &p,
            &split,
            &SplitStateTransitionAuthorization::new(&split, VERSION),
            true,
            VERSION,
        )
        .unwrap();
        unpaid(check(&p, &raw, Recheck, VERSION));
    }
}

#[tokio::test]
async fn should_estimate_the_penalty_when_split_funding_exceeds_principal() {
    let p = platform();
    let mut st = address_funding(926).await;
    let StateTransition::AddressFundingFromAssetLock(AddressFundingFromAssetLockTransition::V0(
        funding,
    )) = &mut st
    else {
        panic!("expected address funding")
    };
    funding.outputs.insert(
        create_output_address_for(41, VERSION),
        Some(dash_to_credits!(2.0)),
    );
    let raw = RawStateTransition::split(&sign_lock(st, 926), None, VERSION).unwrap();
    let result = estimate(&p, &raw, FirstTimeCheck).unwrap();
    let split = decode(&raw);
    let (_, paid, _, errors) = apply(
        &p,
        &split,
        &SplitStateTransitionAuthorization::new(&split, VERSION),
        false,
        VERSION,
    )
    .unwrap();
    assert_matches!(
        &errors[0],
        ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(_))
    );
    assert_eq!(paid.storage_fee, 0);
    assert!(paid.archive_fee > 0);
    assert_eq!(result.fee_result.unwrap(), paid);
    assert_eq!(result.gas_wanted, paid.total_base_fee());
}

#[tokio::test]
async fn should_recheck_top_up_and_address_funding_without_the_instant_lock_quorum() {
    let mut p = platform();
    let owner = sender(&mut p, 922, dash_to_credits!(1.0));
    for transition in [
        sign_lock(top_up(&owner.identity, 923), 923),
        sign_lock(address_funding(924).await, 924),
    ] {
        let raw = RawStateTransition::split(&transition, None, VERSION).unwrap();
        p.config
            .testing_configs
            .disable_instant_lock_signature_verification = true;
        assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
        p.check_tx_proof_verifier
            .evict_split_admission(raw.id(), VERSION.protocol_version);
        // The fixture has no recent signing quorum. Only a fresh admission needs it.
        p.config
            .testing_configs
            .disable_instant_lock_signature_verification = false;
        let rechecked = check(&p, &raw, Recheck, VERSION);
        assert_eq!(rechecked.code, 0);
        assert_eq!(rechecked.gas_wanted, 0);
        unpaid(check(&p, &raw, FirstTimeCheck, VERSION));
    }
}

#[tokio::test]
async fn should_recheck_asset_lock_consumption_and_refuse_bad_possession_proofs() {
    let p = platform();
    let st = create(902, KeyType::ML_DSA_65).await;
    let bad = RawStateTransition::split(&with_tampered_proof(st.clone()), None, VERSION).unwrap();
    for level in [FirstTimeCheck, Recheck] {
        unpaid(check(&p, &bad, level, VERSION));
    }
    let mut invalid = st.clone();
    invalid.set_signature(vec![0; 65].into());
    let invalid = RawStateTransition::split(&invalid, None, VERSION).unwrap();
    for level in [FirstTimeCheck, Recheck] {
        unpaid(check(&p, &invalid, level, VERSION));
    }
    let raw = RawStateTransition::split(&st, None, VERSION).unwrap();
    assert_eq!(check(&p, &raw, FirstTimeCheck, VERSION).code, 0);
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
    let split = decode(&raw);
    apply(
        &p,
        &split,
        &SplitStateTransitionAuthorization::new(&split, VERSION),
        true,
        VERSION,
    )
    .unwrap();
    unpaid(check(&p, &raw, Recheck, VERSION));
}

#[tokio::test]
async fn should_refuse_an_identity_create_with_an_expired_key_unpaid() {
    let p = platform();
    let last_block_time_ms = p.state.load().last_block_info().time_ms;
    for (expires_at, expired) in [(last_block_time_ms, true), (last_block_time_ms + 1, false)] {
        let st = create_expiring_at(902, KeyType::ML_DSA_65, Some(expires_at)).await;
        let raw = RawStateTransition::split(&st, None, VERSION).unwrap();
        for level in [FirstTimeCheck, Recheck] {
            let response = check(&p, &raw, level, VERSION);
            if expired {
                // IdentityPublicKeyAlreadyExpiredError
                assert_eq!(response.code, 40219);
                unpaid(response);
            } else {
                assert_eq!(response.code, 0, "{}", response.info);
            }
        }
    }
}

#[tokio::test]
async fn should_exclude_contract_registration_fee_from_split_gas_wanted() {
    let mut p = platform();
    let owner = sender(&mut p, 926, dash_to_credits!(5.0));
    let key = &owner.critical_key;
    let create = contract_create(&owner.identity, key, &owner.signer).await;
    let legacy = RawStateTransition {
        transaction: create.serialize_to_bytes().unwrap(),
        witness: Some(vec![]),
    };
    let split = RawStateTransition::split(
        &sign(create, &owner.signer, key).await,
        Some(key.key_type()),
        VERSION,
    )
    .unwrap();
    let legacy_res = check(&p, &legacy, FirstTimeCheck, VERSION);
    let split_res = check(&p, &split, FirstTimeCheck, VERSION);
    assert_eq!(legacy_res.code, 0);
    assert_eq!(split_res.code, 0);
    let max_gas = VERSION.consensus.block.unwrap().max_gas;
    let registration = VERSION
        .fee_version
        .data_contract_registration
        .base_contract_registration_fee as i64;
    assert!(registration > 0);
    assert!(
        legacy_res.gas_wanted > 0
            && legacy_res.gas_wanted < registration
            && legacy_res.gas_wanted <= max_gas,
        "legacy gas_wanted={} should exclude registration={registration}",
        legacy_res.gas_wanted
    );
    assert!(
        split_res.gas_wanted > 0
            && split_res.gas_wanted < registration
            && split_res.gas_wanted <= max_gas,
        "split gas_wanted={} should exclude registration={registration} and stay within max_gas={max_gas}",
        split_res.gas_wanted
    );
}

#[tokio::test]
async fn should_recheck_funding_penalty_against_the_lock_alone() {
    let mut p = platform();
    let addresses = Addresses::funded(&mut p);
    // Make the archive fee exceed the lock floor so a one-credit deficit tests the fee.
    let (proof, private) = padded_lock(927, 100_000_000, 10_000);
    let st =
        AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
            proof,
            &private,
            BTreeMap::from([(addresses.p2pkh, (1, dash_to_credits!(0.1)))]),
            BTreeMap::from([
                (create_p2pqkh_address(201), Some(dash_to_credits!(3.0))),
                (create_p2pqkh_address(202), None),
            ]),
            vec![ReduceOutput(0), DeductFromInput(0)],
            &addresses.signer,
            0,
            VERSION,
        )
        .await
        .unwrap();
    let st = sign_lock(sign_inputs(st, &addresses).await, 927);
    let raw = RawStateTransition::split(&st, None, VERSION).unwrap();
    let archive = archive_fee(
        ArchiveBytes {
            tx_bytes: raw.transaction.len() as u64,
            declared_witness_bytes: raw.witness.as_ref().unwrap().len() as u64,
        },
        VERSION,
    )
    .unwrap();
    assert!(
        archive
            > st.required_asset_lock_balance_for_processing_start(VERSION)
                .unwrap()
    );
    let first = check(&p, &raw, FirstTimeCheck, VERSION);
    assert_eq!(first.code, 0, "{first:?}");
    let recheck = check(&p, &raw, Recheck, VERSION);
    assert_eq!(recheck.code, 0, "{recheck:?}");
    record_lock(&p, &st, archive, 1);
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 0);
    record_lock(&p, &st, archive - 1, 2);
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 10530);
    record_lock(&p, &st, 0, 3);
    assert_eq!(check(&p, &raw, Recheck, VERSION).code, 10504);
}
