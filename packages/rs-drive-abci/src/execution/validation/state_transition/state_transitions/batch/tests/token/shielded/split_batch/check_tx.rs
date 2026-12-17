use super::*;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::check_tx::check;
use dpp::state_transition::batch_transition::{
    token_claim_to_pool_transition::v0::TokenClaimToPoolTransitionV0, TokenClaimToPoolTransition,
};
use dpp::state_transition::split_form::split_bundle_sighashes;
use dpp::tokens::token_payment_info::TokenPaymentInfo;

use drive::drive::Drive;

async fn pair(st: StateTransition, wallet: &Wallet) -> RawStateTransition {
    let signed = sign(st, &wallet.signer, &wallet.key).await;
    RawStateTransition::split(&signed, None, &batch_version()).unwrap()
}

fn set_balance(p: &Platform, wallet: &Wallet, target: u64) {
    let id = wallet.id.to_buffer();
    let balance = p
        .drive
        .fetch_identity_balance(id, None, VERSION)
        .unwrap()
        .unwrap();
    if balance > target {
        p.drive
            .remove_from_identity_balance(
                id,
                balance - target,
                &BlockInfo::default(),
                true,
                None,
                VERSION,
            )
            .unwrap();
    } else if balance < target {
        p.drive
            .add_to_identity_balance(
                id,
                target - balance,
                &BlockInfo::default(),
                true,
                None,
                VERSION,
            )
            .unwrap();
    }
}

fn floor(raw: &RawStateTransition, v: &PlatformVersion) -> u64 {
    let StateTransition::Batch(batch) = decode(raw).transition else {
        panic!()
    };
    let bytes = ArchiveBytes {
        tx_bytes: raw.transaction.len() as u64,
        declared_witness_bytes: raw.witness.as_ref().unwrap().len() as u64,
    };
    let errors = batch
        .validate_batch_fee_floor_v2(0, bytes, v)
        .unwrap()
        .errors;
    let [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] =
        errors.as_slice()
    else {
        panic!("{errors:?}")
    };
    error.required_balance
}

#[tokio::test]
async fn should_release_a_reservation_when_a_recheck_refuses_the_pair() {
    let ([platform, _], a, b, id, contract) = pool(true);
    let v = batch_version();
    let mint = decode(&split_group_mint(&a, id, contract, 3).await).transition;
    let prefix = batch_transfer(&a, &b, id, contract, 2, 1).await;
    let original = pair(append_member(prefix.clone(), mint.clone()), &a).await;
    let replacement = pair(
        append_member(
            batch_transfer(&a, &b, id, contract, 2, 2).await,
            mint.clone(),
        ),
        &a,
    )
    .await;
    let mut broken = mint;
    let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(inner)) = token(&mut broken)
    else {
        panic!()
    };
    inner.binding_signature[0] ^= 1;
    let copy = pair(append_member(prefix, broken), &a).await;
    let submit = |raw: &RawStateTransition, level| {
        check(
            &platform,
            &raw.transaction,
            raw.witness.as_ref().unwrap(),
            level,
            &v,
        )
    };
    BUNDLE_CHECKS.set(0);
    let mut unrelated = original.clone();
    unrelated.witness.as_mut().unwrap()[1] ^= 1;
    assert!(!submit(&unrelated, FirstTimeCheck).unwrap().is_valid());
    let verifier = &platform.check_tx_proof_verifier;
    assert!(verifier
        .rejected_split(original.id(), v.protocol_version)
        .is_none());
    let mut bad_identity = unrelated;
    let hash = hash_single(bad_identity.witness.as_ref().unwrap());
    bad_identity.transaction[2..34].copy_from_slice(&hash);
    let mut bad_hash = original.clone();
    *bad_hash.transaction.last_mut().unwrap() ^= 1;
    for bad in [bad_identity, bad_hash] {
        let result = submit(&bad, FirstTimeCheck).unwrap();
        assert!(!result.is_valid(), "{result:?}");
        assert_eq!(
            verifier.rejected_split(bad.id(), v.protocol_version),
            result.errors.first().cloned()
        );
        assert_eq!(BUNDLE_CHECKS.get(), 0);
    }
    for _ in 0..2 {
        let result = submit(&copy, FirstTimeCheck).unwrap();
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::InvalidShieldedProofError(_)
                )]
            ),
            "{result:?}"
        );
        assert_eq!(BUNDLE_CHECKS.get(), 1);
    }
    for level in [FirstTimeCheck, FirstTimeCheck, Recheck] {
        let result = submit(&original, level).unwrap();
        assert!(result.is_valid(), "{result:?}");
        assert_eq!(BUNDLE_CHECKS.get(), 2);
    }
    assert!(matches!(
        submit(&replacement, FirstTimeCheck),
        Err(Error::Execution(
            ExecutionError::CheckTxProofVerificationBusy
        ))
    ));
    set_balance(&platform, &a, floor(&original, &v));
    let result = submit(&original, Recheck).unwrap();
    assert!(
        matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::IdentityInsufficientBalanceError(_)
            )]
        ),
        "{result:?}"
    );
    assert_eq!(BUNDLE_CHECKS.get(), 3);
    set_balance(&platform, &a, dash_to_credits!(2.0));
    let result = submit(&replacement, FirstTimeCheck).unwrap();
    assert!(result.is_valid(), "{result:?}");
    assert_eq!(BUNDLE_CHECKS.get(), 4);
}

#[tokio::test]
async fn should_run_unpaid_checks_before_the_proof_of_a_split_form_batch() {
    let ([platform, stale], a, b, id, contract) = pool(true);
    let ([limited, _], ..) = pool_with_budget(true, Some(1));
    let v = batch_version();
    let mut mint = decode(&split_group_mint(&a, id, contract, 3).await).transition;
    let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(inner)) = token(&mut mint) else {
        panic!()
    };
    let nullifier = inner.actions[0].nullifier;
    let mut st = append_member(batch_transfer(&a, &b, id, contract, 2, 1).await, mint);
    let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
        panic!()
    };
    batch.user_fee_increase = 100;
    let raw = pair(st, &a).await;
    let minimum = floor(&raw, &v);
    BUNDLE_CHECKS.set(0);
    let refused = |node: &Platform, level| {
        let result = check(
            node,
            &raw.transaction,
            raw.witness.as_ref().unwrap(),
            level,
            &v,
        )
        .unwrap();
        assert!(!result.is_valid(), "{result:?}");
        assert_eq!(
            result.data.as_ref().unwrap().priority,
            100_000_000 / raw.transaction.len() as u32
        );
        assert_eq!(BUNDLE_CHECKS.get(), 0);
        result
    };
    stale
        .drive
        .merge_identity_contract_nonce(
            a.id.to_buffer(),
            contract.to_buffer(),
            2,
            &BlockInfo::default(),
            true,
            None,
            &mut vec![],
            &v,
        )
        .unwrap();
    for level in [FirstTimeCheck, Recheck] {
        assert!(refused(&stale, level).data.unwrap().item_index.is_none());
        assert!(refused(&limited, level).data.unwrap().item_index.is_some());
        for balance in [minimum - 1, minimum] {
            set_balance(&platform, &a, balance);
            let result = refused(&platform, level);
            assert_eq!(
                result.data.unwrap().item_index.is_some(),
                balance == minimum
            );
            assert!(
                matches!(result.errors.as_slice(), [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] if error.required_balance > balance),
                "{:?}",
                result.errors
            );
        }
    }
    set_balance(&platform, &a, dash_to_credits!(2.0));
    let mut ops = platform
        .drive
        .create_token_shielded_pool_trees_operations(id.to_buffer(), true, &mut None, None, &v)
        .unwrap();
    ops.extend(Drive::insert_token_pool_nullifiers(id.to_buffer(), &[nullifier], &v).unwrap());
    platform
        .drive
        .apply_batch_low_level_drive_operations(None, None, ops, &mut vec![], &v.drive)
        .unwrap();
    for level in [FirstTimeCheck, Recheck] {
        let result = refused(&platform, level);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::NullifierAlreadySpentError(_)
                )]
            ),
            "{result:?}"
        );
    }
}

async fn check_signed_bad_proof(
    platforms: &[Platform; 2],
    signer: &Wallet,
    st: StateTransition,
    legacy: StateTransition,
) {
    let v = batch_version();
    let raw = pair(st, signer).await;
    let old = signed_with(legacy, &signer.signer, &signer.key)
        .await
        .serialize_to_bytes()
        .unwrap();
    BUNDLE_CHECKS.set(0);
    for level in [FirstTimeCheck, Recheck] {
        let result = check(&platforms[1], &old, &[], level, &v).unwrap();
        assert!(result.is_valid(), "{result:?}");
    }
    let submit = |level| {
        check(
            &platforms[0],
            &raw.transaction,
            raw.witness.as_ref().unwrap(),
            level,
            &v,
        )
    };
    let result = submit(Recheck).unwrap();
    assert!(result.is_valid(), "{result:?}");
    assert_eq!(BUNDLE_CHECKS.get(), 0);
    let result = submit(FirstTimeCheck).unwrap();
    assert!(
        matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        ),
        "{result:?}"
    );
    assert_eq!(BUNDLE_CHECKS.get(), 1);
    // A signed proof failure, unlike a broken signature, holds the nonce.
    assert!(matches!(
        submit(FirstTimeCheck),
        Err(Error::Execution(
            ExecutionError::CheckTxProofVerificationBusy
        ))
    ));
    // A retry checks the signatures again before observing the proof cooldown.
    assert_eq!(BUNDLE_CHECKS.get(), 2);
}

#[tokio::test]
async fn should_verify_every_bundle_of_a_split_form_batch_in_check_tx() {
    let (platforms, a, b, id, contract) = pool(true);
    let mint = split_group_mint(&a, id, contract, 2).await;
    let mut proposal = decode(&mint).transition;
    let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) = token(&mut proposal) else {
        panic!()
    };
    let mut info = t.base.using_group_info().unwrap();
    info.action_is_proposer = false;
    commit(&platforms, mint, None);
    let [bad, _] = replacement_mints(100, info.action_id);
    let confirmation = build_split_token_mint_to_pool_group_confirmation(
        id, b.id, contract, 0, 100, bad, info, &b.key, 1, 0, &b.signer, VERSION,
    )
    .await
    .unwrap();
    let st = append_member(
        decode(&confirmation).transition,
        batch_transfer(&b, &a, id, contract, 2, 1).await,
    );
    check_signed_bad_proof(&platforms, &b, st.clone(), st).await;

    let (platforms, a, b, id, contract) = pool(false);
    let prefix = batch_transfer(&a, &b, id, contract, 2, 1).await;
    let (_, mut authorize) = output_bundle(445);
    let mut proof = authorize([0; 32]).proof;
    proof[0] ^= 1;
    let claim = |params: OrchardBundleParams, amount| {
        let mut st = prefix.clone();
        let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
            panic!()
        };
        let claim = TokenClaimToPoolTransitionV0 {
            base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                token_id: id,
                data_contract_id: contract,
                identity_contract_nonce: 3,
                ..Default::default()
            }),
            distribution_type: TokenDistributionType::OncePerIdentity,
            actions: params.actions,
            anchor: params.anchor,
            proof: proof.clone(),
            binding_signature: params.binding_signature,
            ..Default::default()
        };
        batch
            .transitions
            .push(BatchedTransition::Token(TokenTransition::ClaimToPool(
                TokenClaimToPoolTransition::new(claim, amount),
            )));
        st
    };
    let stale = claim(authorize([0; 32]), Some(444));
    let legacy = signed_with(stale.clone(), &a.signer, &a.key)
        .await
        .serialize_to_bytes()
        .unwrap();
    let split = pair(stale, &a).await;
    BUNDLE_CHECKS.set(0);
    for (tx, witness) in [
        (&legacy, &[][..]),
        (&split.transaction, split.witness.as_deref().unwrap()),
    ] {
        for level in [FirstTimeCheck, Recheck] {
            let result = check(&platforms[0], tx, witness, level, &batch_version()).unwrap();
            assert_eq!(result.errors[0].code(), 40727, "{result:?}");
            assert_eq!(result.data.unwrap().item_index, Some(1));
            assert_eq!(BUNDLE_CHECKS.get(), 0);
        }
    }
    let hash =
        split_bundle_sighashes(&claim(authorize([0; 32]), Some(445)), &batch_version()).unwrap()[0];
    check_signed_bad_proof(
        &platforms,
        &a,
        claim(authorize(hash), Some(445)),
        claim(authorize(hash), None),
    )
    .await;
}

#[tokio::test]
async fn should_hold_a_sponsored_batch_with_a_bundle_to_the_unsponsored_floor() {
    let mut platforms = [
        platform_with_latest_version(),
        platform_with_latest_version(),
    ];
    let [(buyer, contract, id), _] = platforms.each_mut().map(|p| {
        let owner = Wallet::new(p, 251);
        let buyer = Wallet::new(p, 252);
        let (contract, id) = sponsoring_card_game_contract(p, owner.id, VERSION);
        add_tokens_to_identity(p, id, buyer.id, SHIELDED);
        (buyer, contract, id)
    });
    let first = split_card_payment(
        &platforms,
        &buyer,
        &contract,
        id,
        GasFeesPaidBy::ContractOwner,
        CARD_COST,
    )
    .await;
    let ty = contract.document_type_for_name("card").unwrap();
    let (doc, entropy) = random_card(&mut StdRng::seed_from_u64(254), ty, buyer.id, 3, VERSION);
    let next = BatchTransition::new_document_creation_transition_from_document(
        doc,
        ty,
        entropy.0,
        &buyer.key,
        3,
        0,
        Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
            gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
            maximum_token_cost: Some(CARD_COST),
            ..Default::default()
        })),
        &buyer.signer,
        VERSION,
        None,
    )
    .await
    .unwrap();
    let raw = pair(append_member(decode(&first).transition, next), &buyer).await;
    let mut v = batch_version();
    v.fee_version.batch_witness_byte_fee = 37;
    let minimum = floor(&raw, &v);
    assert!(minimum > compute_shielded_verification_fee(2, &v).unwrap());
    set_balance(&platforms[0], &buyer, minimum - 1);
    BUNDLE_CHECKS.set(0);
    for level in [FirstTimeCheck, Recheck] {
        let result = check(
            &platforms[0],
            &raw.transaction,
            raw.witness.as_ref().unwrap(),
            level,
            &v,
        )
        .unwrap();
        assert!(
            matches!(result.errors.as_slice(), [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] if error.required_balance == minimum),
            "{result:?}"
        );
        assert_eq!(BUNDLE_CHECKS.get(), 0);
    }
}
