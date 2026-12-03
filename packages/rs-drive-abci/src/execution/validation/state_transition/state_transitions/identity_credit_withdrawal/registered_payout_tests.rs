use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::test::helpers::{
    fast_forward_to_block::fast_forward_to_block, setup::TestPlatformBuilder,
};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::registered_payout_withdrawal_error::RegisteredPayoutWithdrawalRefusal;
use dpp::consensus::{state::state_error::StateError, ConsensusError};
use dpp::dash_to_credits;
use dpp::dashcore::{PubkeyHash, ScriptBuf, ScriptHash};
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::{signer::Signer, IdentityPublicKey, IdentityV0};
use dpp::platform_value::Identifier;
use dpp::serialization::{PlatformSerializable, Signable};
use dpp::state_transition::identity_credit_withdrawal_transition::{
    v1::IdentityCreditWithdrawalTransitionV1, v2::IdentityCreditWithdrawalTransitionV2,
};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use dpp::withdrawal::payout_policy::{PayoutPolicy, PayoutPolicyEntry};
use drive::drive::Drive;
use rand::rngs::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;

async fn signed(
    mut transition: StateTransition,
    key: &IdentityPublicKey,
    signer: &SimpleSigner,
) -> StateTransition {
    let signature = signer
        .sign(key, &transition.signable_bytes().unwrap())
        .await
        .unwrap();
    assert!(transition.set_signature(signature));
    transition.set_signature_public_key_id(key.id());
    transition
}

#[tokio::test]
async fn should_authorize_registered_payouts_using_candidate_policy_and_enabled_owner_key() {
    let version = PlatformVersion::latest();
    let platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false);
    let now = BlockInfo::default_with_time(1_200_001_000);
    let owner = Identifier::new([21; 32]);
    let balance = dash_to_credits!(1.0);
    let mut rng = StdRng::seed_from_u64(168);
    let mut signer = SimpleSigner::default();
    let (owner_key, private) =
        IdentityPublicKey::random_masternode_owner_key_with_rng(7, &mut rng, version).unwrap();
    signer.add_identity_public_key(owner_key.clone(), private);
    let (disabled_owner_key, private) =
        IdentityPublicKey::random_masternode_owner_key_with_rng(9, &mut rng, version).unwrap();
    signer.add_identity_public_key(disabled_owner_key.clone(), private);
    let (transfer_key, private) =
        IdentityPublicKey::random_masternode_transfer_key_with_rng(12, &mut rng, version).unwrap();
    signer.add_identity_public_key(transfer_key.clone(), private);
    let mut disabled = disabled_owner_key.clone();
    disabled.set_disabled_at(now.time_ms - 1);
    let identity = IdentityV0 {
        id: owner,
        public_keys: [
            (owner_key.id(), owner_key.clone()),
            (disabled.id(), disabled),
            (transfer_key.id(), transfer_key.clone()),
        ]
        .into(),
        balance,
        revision: 0,
    };
    platform
        .drive
        .add_to_system_credits(balance, None, version)
        .unwrap();
    platform
        .drive
        .add_new_identity(identity.into(), true, &now, true, None, version)
        .unwrap();
    let state = platform.state.load();
    let policy = PayoutPolicy::new(vec![
        PayoutPolicyEntry {
            script: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([3; 20])),
            share_bps: 100,
        },
        PayoutPolicyEntry {
            script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([7; 20])),
            share_bps: 9_900,
        },
    ])
    .unwrap();
    let amount = policy.minimum_gross_credits(1, version).unwrap();
    let transition = IdentityCreditWithdrawalTransitionV2 {
        identity_id: owner,
        nonce: 2,
        amount,
        policy_commitment: policy.commitment(&owner),
        core_fee_per_byte: 1,
        ..Default::default()
    };
    let valid = signed(transition.clone().into(), &owner_key, &signer).await;
    let wrong_purpose = signed(transition.clone().into(), &transfer_key, &signer).await;
    let disabled = signed(transition.clone().into(), &disabled_owner_key, &signer).await;
    let stale = signed(
        IdentityCreditWithdrawalTransitionV2 {
            policy_commitment: [0; 32],
            ..transition.clone()
        }
        .into(),
        &owner_key,
        &signer,
    )
    .await;
    let below_floor = signed(
        IdentityCreditWithdrawalTransitionV2 {
            amount: amount - 1_000,
            ..transition.clone()
        }
        .into(),
        &owner_key,
        &signer,
    )
    .await;
    let fee_consumes_gross = signed(
        IdentityCreditWithdrawalTransitionV2 {
            amount: CREDITS_PER_DUFF,
            ..transition.clone()
        }
        .into(),
        &owner_key,
        &signer,
    )
    .await;

    for (request, enrolled, refusal) in [
        (
            &valid,
            false,
            Some(RegisteredPayoutWithdrawalRefusal::NotEnrolled),
        ),
        (
            &stale,
            true,
            Some(RegisteredPayoutWithdrawalRefusal::StalePolicy),
        ),
        (
            &fee_consumes_gross,
            true,
            Some(RegisteredPayoutWithdrawalRefusal::FeeConsumesGross {
                fee_duffs: policy.asset_unlock_size().unwrap(),
            }),
        ),
        (
            &below_floor,
            true,
            Some(RegisteredPayoutWithdrawalRefusal::OutputBelowMinimum {
                index: 0,
                min_duffs: 1_000,
            }),
        ),
        (&wrong_purpose, true, None),
        (&disabled, true, None),
        (&valid, true, None),
    ] {
        let tx = platform.drive.grove.start_transaction();
        if enrolled {
            platform
                .drive
                .store_masternode_payout_policy(&owner, &policy, &tx, version)
                .unwrap();
        }
        let processing = platform
            .platform
            .process_raw_state_transitions(
                &[request.serialize_to_bytes().unwrap()],
                &state,
                &now,
                &tx,
                version,
                false,
                None,
            )
            .unwrap();
        let result = &processing.execution_results()[0];
        if let Some(expected) = refusal {
            let StateTransitionExecutionResult::PaidConsensusError {
                error:
                    ConsensusError::StateError(StateError::RegisteredPayoutWithdrawalError(error)),
                actual_fees,
                ..
            } = result
            else {
                panic!("expected a paid payout refusal, got {result:?}");
            };
            assert_eq!(*error.reason(), expected);
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_balance(owner.into_buffer(), Some(&tx), version)
                    .unwrap(),
                Some(balance - actual_fees.total_base_fee())
            );
        } else if std::ptr::eq(request, &valid) {
            assert!(
                matches!(
                    result,
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                ),
                "{result:?}"
            );
            assert!(
                platform
                    .drive
                    .fetch_identity_balance(owner.into_buffer(), Some(&tx), version)
                    .unwrap()
                    .unwrap()
                    <= balance - amount
            );
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_nonce(owner.into_buffer(), true, Some(&tx), version)
                    .unwrap()
                    .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
                Some(2)
            );
            platform
                .drive
                .grove
                .commit_transaction(tx)
                .unwrap()
                .unwrap();
            let proof = platform
                .drive
                .prove_state_transition(request, None, version)
                .unwrap()
                .into_data()
                .unwrap();
            let (_, outcome) = Drive::verify_state_transition_was_executed_with_proof(
                request,
                &now,
                &proof,
                &|_| Ok(None),
                version,
            )
            .unwrap();
            assert!(outcome.is_execution_proved());
        } else {
            assert!(
                matches!(
                    result,
                    StateTransitionExecutionResult::UnpaidConsensusError(_)
                ),
                "{result:?}"
            );
        }
    }

    let legacy = signed(
        IdentityCreditWithdrawalTransitionV1 {
            identity_id: owner,
            nonce: 3,
            amount,
            core_fee_per_byte: 1,
            ..Default::default()
        }
        .into(),
        &owner_key,
        &signer,
    )
    .await;
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .disable_identity_keys(
            owner.to_buffer(),
            vec![transfer_key.id()],
            now.time_ms - 1,
            &now,
            true,
            Some(&tx),
            version,
        )
        .unwrap();
    let result = platform
        .platform
        .process_raw_state_transitions(
            &[legacy.serialize_to_bytes().unwrap()],
            &state,
            &now,
            &tx,
            version,
            false,
            None,
        )
        .unwrap();
    assert!(matches!(
        result.execution_results().as_slice(),
        [StateTransitionExecutionResult::UnpaidConsensusError(
            ConsensusError::StateError(
                StateError::IdentityPublicKeyIsDisabledError(_)
                    | StateError::MissingTransferKeyError(_)
            ),
        )]
    ));

    let mut paused = state.as_ref().clone();
    paused.set_emergency_switch_status(
        EmergencySwitch::StopTransfersToCore,
        EmergencySwitchStatus::default()
            .advance(2, 4, now.time_ms - 1, version)
            .unwrap(),
    );
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .store_masternode_payout_policy(&owner, &policy, &tx, version)
        .unwrap();
    let paused_request = signed(
        IdentityCreditWithdrawalTransitionV2 {
            nonce: 3,
            ..transition
        }
        .into(),
        &owner_key,
        &signer,
    )
    .await;
    let result = platform
        .platform
        .process_raw_state_transitions(
            &[paused_request.serialize_to_bytes().unwrap()],
            &paused,
            &now,
            &tx,
            version,
            false,
            None,
        )
        .unwrap();
    assert!(
        matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::StateError(
                    StateError::StateTransitionRefusedByEmergencySwitchError(_)
                )
            )]
        ),
        "{:?}",
        result.execution_results()
    );
}
