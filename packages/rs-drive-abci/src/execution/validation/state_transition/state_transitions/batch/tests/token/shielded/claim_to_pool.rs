use super::token_shielded_pool_tests::{
    assert_check_tx_accepts, assert_check_tx_rejects, assert_tokens_conserved, build_shield_bundle,
    dummy_bundle, identity_token_balance, nullifier_is_spent, pool_balance, pool_notes_count,
    process, OWNER_INITIAL_BALANCE,
};
use super::*;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::associated_token::token_configuration::accessors::v1::TokenConfigurationV1Setters;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v1::TokenDistributionRulesV1Setters;
use dpp::data_contract::associated_token::token_once_per_identity_distribution::v0::TokenOncePerIdentityDistributionV0;
use dpp::data_contract::associated_token::token_once_per_identity_distribution::TokenOncePerIdentityDistribution;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::shielded::TokenClaimToPoolBundle;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::tokens::calculate_token_id;
use platform_version::version::mocks::v7_test::TEST_PLATFORM_V7;
use platform_version::version::PlatformVersion;

#[tokio::test]
async fn should_refuse_out_of_range_claim_to_pool_amounts_unpaid_before_the_proof() {
    let version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let (owner, signer, key) = setup_identity(&mut platform, 9403, dash_to_credits!(1.0));
    for amount in [0, i64::MAX as u64 + 1] {
        let claim = BatchTransition::new_token_claim_to_pool_transition(
            calculate_token_id(&[3; 32], 0).into(),
            owner.id(),
            Identifier::from([3; 32]),
            0,
            TokenDistributionType::OncePerIdentity,
            None,
            TokenClaimToPoolBundle {
                bundle: dummy_bundle(),
                amount: Some(amount),
            },
            None,
            &key,
            1,
            0,
            &signer,
            version,
            None,
        )
        .await
        .unwrap();
        assert_matches!(
            assert_check_tx_rejects(&platform, &claim).as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidTokenAmountError(_)
            )]
        );
        assert_matches!(
            process(&platform, &claim).execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(BasicError::InvalidTokenAmountError(_))
            )]
        );
    }
}

#[tokio::test]
async fn should_refuse_claim_to_pool_v1_unpaid_before_activation() {
    exercise_claim(PlatformVersion::get(15).unwrap(), Some(445), 445, false).await;
}

#[tokio::test]
async fn should_keep_claim_to_pool_v0_before_and_after_activation() {
    exercise_claim(PlatformVersion::get(15).unwrap(), None, 445, false).await;
    exercise_claim(PlatformVersion::latest(), None, 445, false).await;
}

#[tokio::test]
async fn should_execute_claim_to_pool_v1() {
    exercise_claim(PlatformVersion::latest(), Some(445), 445, false).await;
}

#[tokio::test]
async fn should_reject_a_bad_claim_to_pool_proof_in_check_tx_only_for_v1_and_charge_in_a_block() {
    exercise_claim(PlatformVersion::latest(), Some(445), 445, true).await;
    exercise_claim(PlatformVersion::latest(), None, 445, true).await;
}

#[tokio::test]
async fn should_reject_a_stale_claim_to_pool_amount_before_proof_verification() {
    exercise_claim(PlatformVersion::latest(), Some(444), 444, false).await;
    // A bad proof cannot mask a stale amount.
    exercise_claim(PlatformVersion::latest(), Some(444), 444, true).await;
}

#[tokio::test]
async fn should_refuse_a_claim_to_pool_bundle_proving_less_than_the_signed_amount() {
    exercise_claim(PlatformVersion::latest(), Some(445), 444, false).await;
}

async fn exercise_claim(
    platform_version: &PlatformVersion,
    amount: Option<u64>,
    proved_amount: u64,
    corrupt: bool,
) {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(platform_version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    let (owner, signer, key) = setup_identity(&mut platform, 9401, dash_to_credits!(1.0));
    let owner_id = owner.id();
    let (contract, token_id) = create_token_contract_with_owner_identity(
        &mut platform,
        owner_id,
        Some(|configuration: &mut TokenConfiguration| {
            configuration.set_has_shielded_pool(true);
            configuration
                .distribution_rules_mut()
                .set_once_per_identity_distribution(Some(TokenOncePerIdentityDistribution::V0(
                    TokenOncePerIdentityDistributionV0 { amount: 445 },
                )));
        }),
        None,
        None,
        None,
        platform_version,
    );
    let mut bundle = build_shield_bundle(
        proved_amount,
        9402,
        TokenTransitionActionType::ClaimToPool,
        token_id,
        owner_id,
    );
    let nullifiers: Vec<_> = bundle
        .actions
        .iter()
        .map(|action| action.nullifier)
        .collect();
    if corrupt {
        // Sign the corrupted proof so the identity signature still verifies.
        bundle.proof[0] ^= 1;
    }
    let sign_claim = |bundle, amount| {
        BatchTransition::new_token_claim_to_pool_transition(
            token_id,
            owner_id,
            contract.id(),
            0,
            TokenDistributionType::OncePerIdentity,
            None,
            TokenClaimToPoolBundle { bundle, amount },
            None,
            &key,
            2,
            0,
            &signer,
            platform_version,
            None,
        )
    };
    let transition = sign_claim(bundle, amount).await.unwrap();
    let nonce = || {
        platform
            .drive
            .fetch_identity_contract_nonce(
                owner_id.to_buffer(),
                contract.id().to_buffer(),
                true,
                None,
                platform_version,
            )
            .unwrap()
            .unwrap_or_default()
            & IDENTITY_NONCE_VALUE_FILTER
    };
    let balance = || {
        platform
            .drive
            .fetch_identity_balance(owner_id.to_buffer(), None, platform_version)
            .unwrap()
            .unwrap()
    };
    let before = balance();
    let initial_nonce = nonce();
    let inactive = amount.is_some() && platform_version.protocol_version == 15;
    let stale = amount.is_some_and(|stated| stated != 445);
    let invalid_proof = corrupt || proved_amount != amount.unwrap_or(445);
    if inactive {
        assert_matches!(
            assert_check_tx_rejects(&platform, &transition).as_slice(),
            [ConsensusError::BasicError(
                BasicError::StateTransitionNotActiveError(_)
            )]
        );
    } else if stale {
        let errors = assert_check_tx_rejects(&platform, &transition);
        assert_matches!(errors.as_slice(), [ConsensusError::StateError(
            StateError::TokenClaimToPoolAmountMismatchError(e)
        )] if e.stated_amount() == 444 && e.resolved_amount() == 445 && *e.token_id() == token_id);
        assert_eq!(errors[0].code(), 40727);
        // A corrected claim can still use the same nonce at admission.
        let corrected_bundle = build_shield_bundle(
            445,
            9404,
            TokenTransitionActionType::ClaimToPool,
            token_id,
            owner_id,
        );
        let corrected = sign_claim(corrected_bundle, Some(445)).await.unwrap();
        assert_check_tx_accepts(&platform, &corrected);
    } else if invalid_proof && amount.is_some() {
        let errors = assert_check_tx_rejects(&platform, &transition);
        assert_eq!(errors[0].code(), 40902);
        assert_matches!(
            errors.as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        );
    } else {
        assert_check_tx_accepts(&platform, &transition);
    }
    assert_eq!(nonce(), initial_nonce);
    assert_eq!(balance(), before);
    for nullifier in &nullifiers {
        assert!(!nullifier_is_spent(&platform, token_id, nullifier));
    }
    // Replay the identical signed bytes through the authorization processor before committing
    // the network processor's transaction. Both see the same pre-claim distribution.
    let mock_result = (platform_version.protocol_version
        == PlatformVersion::latest().protocol_version)
        .then(|| {
            let mut state = platform.state.load().as_ref().clone();
            state.set_current_protocol_version_in_consensus(TEST_PLATFORM_V7.protocol_version);
            let transaction = platform.drive.grove.start_transaction();
            platform
                .platform
                .process_raw_state_transitions(
                    &[transition.serialize_to_bytes().unwrap()],
                    &state,
                    &BlockInfo::default(),
                    &transaction,
                    &TEST_PLATFORM_V7,
                    false,
                    None,
                )
                .unwrap()
                .into_execution_results()
        });
    let result = process(&platform, &transition);
    if let Some(mock) = mock_result {
        assert_eq!(&mock, result.execution_results());
    }
    let results = result.execution_results();
    let minted = if inactive {
        assert_matches!(
            results.as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(_))
            )]
        );
        0
    } else if stale {
        assert_matches!(results.as_slice(), [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenClaimToPoolAmountMismatchError(e)), ..
        }] if e.stated_amount() == 444 && e.resolved_amount() == 445 && *e.token_id() == token_id);
        0
    } else if invalid_proof {
        assert_matches!(
            results.as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
                ..
            }]
        );
        0
    } else {
        assert_matches!(
            results.as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        445
    };
    if inactive {
        assert_eq!(nonce(), initial_nonce);
        assert_eq!(balance(), before);
    } else {
        assert_eq!(nonce(), 2);
        let fee = match &results[0] {
            StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => {
                fee_result.total_base_fee()
            }
            StateTransitionExecutionResult::PaidConsensusError {
                error, actual_fees, ..
            } => {
                assert_eq!(error.code(), if stale { 40727 } else { 40902 });
                actual_fees.total_base_fee()
            }
            other => panic!("expected a paid result, got {other:?}"),
        };
        assert!(fee > 0);
        assert_eq!(balance(), before - fee);
    }
    assert_eq!(pool_balance(&platform, token_id), minted);
    assert_eq!(
        pool_notes_count(&platform, token_id),
        if minted == 0 {
            0
        } else {
            nullifiers.len() as u64
        }
    );
    assert_eq!(
        identity_token_balance(&platform, token_id, owner_id),
        Some(OWNER_INITIAL_BALANCE)
    );
    assert_eq!(
        platform
            .drive
            .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
            .unwrap(),
        Some(OWNER_INITIAL_BALANCE + minted)
    );
    assert_eq!(
        platform
            .drive
            .fetch_once_per_identity_distribution_claim(
                token_id.to_buffer(),
                owner_id,
                None,
                platform_version,
            )
            .unwrap()
            .is_some(),
        minted > 0
    );
    for nullifier in &nullifiers {
        assert_eq!(
            nullifier_is_spent(&platform, token_id, nullifier),
            minted > 0
        );
    }
    assert_tokens_conserved(&platform);

    if inactive {
        // Reuse the exact bytes refused by the last block before activation.
        let mut state = platform.state.load().as_ref().clone();
        let active = PlatformVersion::latest();
        state.set_current_protocol_version_in_consensus(active.protocol_version);
        let transaction = platform.drive.grove.start_transaction();
        let activated = platform
            .platform
            .process_raw_state_transitions(
                &[transition.serialize_to_bytes().unwrap()],
                &state,
                &BlockInfo::default(),
                &transaction,
                active,
                false,
                None,
            )
            .unwrap();
        assert_matches!(
            activated.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
    }
}
