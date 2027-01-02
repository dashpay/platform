use super::*;
use crate::execution::validation::state_transition::authorization::split_authorization_tests::check_tx::set_witness_limit;
use crate::execution::validation::state_transition::processor::traits::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::authorization::TransitionForm;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::check_batch_anchors;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::check_tx::{check, OMIT_POOL_READ_COST};
use super::super::token_shielded_pool_tests::nullifier_is_spent;
use super::super::pool_read_admission::{
    assert_pool_reads_are_metered, assert_stale_anchor_is_refused_unpaid, pool_reads_fee,
};
use dpp::state_transition::batch_transition::{
    token_claim_to_pool_transition::v0::TokenClaimToPoolTransitionV0, TokenClaimToPoolTransition,
    TokenShieldedTransferTransition,
};
use dpp::state_transition::split_form::{
    split_bundle_sighashes, DecodedStateTransition, SplitStateTransition,
};
use dpp::tokens::token_payment_info::TokenPaymentInfo;

use drive::drive::Drive;

#[test]
fn should_refuse_an_unrepresentable_bundle_amount_before_anchor_reads() {
    let platform = platform_with_latest_version();
    let batch = BatchTransition::V1(BatchTransitionV1 {
        transitions: vec![BatchedTransition::Token(TokenTransition::MintToPool(
            TokenMintToPoolTransition::V0(TokenMintToPoolTransitionV0 {
                amount: i64::MAX as u64 + 1,
                ..Default::default()
            }),
        ))],
        ..Default::default()
    });
    for form in [TransitionForm::Split, TransitionForm::Legacy] {
        let mut reads = vec![];
        let result =
            check_batch_anchors(&batch, form, &platform.drive, &mut reads, &batch_version())
                .unwrap();
        assert!(matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::InvalidShieldedProofError(_)
            )]
        ));
        assert!(reads.is_empty());
    }
}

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

    // An internal error evicts just the matching pair, even if a late recheck
    // names an earlier transaction in the same contract nonce domain.
    let mut incompatible = v.clone();
    incompatible
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .identity_minimum_balance_pre_check = 99;
    let fail_recheck = |raw: &RawStateTransition| {
        assert!(matches!(
            check(
                &platform,
                &raw.transaction,
                raw.witness.as_deref().unwrap(),
                Recheck,
                &incompatible
            ),
            Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                received: 99,
                ..
            }))
        ));
    };
    fail_recheck(&original);
    assert!(matches!(
        submit(&original, FirstTimeCheck),
        Err(Error::Execution(
            ExecutionError::CheckTxProofVerificationBusy
        ))
    ));
    fail_recheck(&replacement);
    assert!(submit(&original, FirstTimeCheck).unwrap().is_valid());

    // A smaller block budget evicts the pair without caching a permanent rejection.
    set_witness_limit(&platform, 1);
    for level in [FirstTimeCheck, Recheck] {
        let result = submit(&original, level).unwrap();
        assert_eq!(
            result.errors.first().map(|e| e.code()),
            Some(10602),
            "{result:?}"
        );
        let data = result.data.unwrap();
        assert_eq!(data.gas_wanted, 0);
        assert_eq!(data.item_index, None);
        assert!(verifier
            .rejected_split(original.id(), v.protocol_version)
            .is_none());
    }
    set_witness_limit(&platform, v.consensus.max_witness_bytes);
    assert!(submit(&replacement, FirstTimeCheck).unwrap().is_valid());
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

#[tokio::test]
async fn should_price_each_pool_read_once_and_refuse_a_stale_anchor_unpaid() {
    let (platforms, a, b, id, contract) = pool(true);
    let v = batch_version();
    commit(&platforms, a.shield(id, contract, 10_000, 2).await, None);
    let [platform, stale] = &platforms;
    let (fvk, ask, _) = spend_keys();
    let (note, anchor, path) = spendable_note(6_000, 9);
    insert_token_pool_anchor(platform, id, &anchor);
    let burn = build_split_token_burn_from_pool_transition(
        id,
        a.id,
        contract,
        0,
        vec![spendable(note, path)],
        4_000,
        &wallet_address(),
        &fvk,
        &ask,
        anchor,
        [2; 36],
        None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
        &a.key,
        4,
        0,
        &a.signer,
        &Prover,
        VERSION,
    )
    .await
    .unwrap();
    let mut member = decode(&burn).transition;
    let TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(spend)) = token(&mut member)
    else {
        panic!()
    };
    let mut operations = vec![];
    for action in &spend.actions {
        assert!(!platform
            .drive
            .has_token_pool_nullifier(
                &id.to_buffer(),
                &action.nullifier,
                None,
                &mut operations,
                &v
            )
            .unwrap());
    }
    let spent: Vec<[u8; 32]> = spend
        .actions
        .iter()
        .map(|action| action.nullifier)
        .collect();
    let nullifiers = operations.len();
    assert!(nullifiers > 0);
    assert!(platform
        .drive
        .has_token_pool_anchor(&id.to_buffer(), &spend.anchor, None, &mut operations, &v)
        .unwrap());
    assert!(operations.len() > nullifiers);
    let reads = platform
        .drive
        .calculate_fee(None, Some(operations), &BlockInfo::default().epoch, &v)
        .unwrap();
    assert!(reads.processing_fee > 0);
    let prefix = batch_transfer(&a, &b, id, contract, 3, 1).await;
    let raw = pair(append_member(prefix, member), &a).await;
    let submit = |node: &Platform, level| {
        check(
            node,
            &raw.transaction,
            raw.witness.as_deref().unwrap(),
            level,
            &v,
        )
        .unwrap()
    };
    let minimum = floor(&raw, &v);
    BUNDLE_CHECKS.set(0);
    let stale_results = [FirstTimeCheck, Recheck].map(|level| {
        let rejected = submit(stale, level);
        assert!(
            matches!(
                rejected.errors.as_slice(),
                [ConsensusError::StateError(StateError::InvalidAnchorError(
                    _
                ))]
            ),
            "{rejected:?}"
        );
        assert_eq!(BUNDLE_CHECKS.get(), 0);
        rejected.data.unwrap()
    });
    for level in [FirstTimeCheck, Recheck] {
        set_balance(platform, &a, dash_to_credits!(2.0));
        OMIT_POOL_READ_COST.set(true);
        let unmetered = submit(platform, level).into_data().unwrap();
        set_balance(platform, &a, minimum);
        let short = submit(platform, level);
        let [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] =
            short.errors.as_slice()
        else {
            panic!("{short:?}")
        };
        let balance = error.required_balance;
        set_balance(platform, &a, balance);
        assert!(submit(platform, level).is_valid());
        OMIT_POOL_READ_COST.set(false);
        let refusal = submit(platform, level);
        assert!(
            matches!(refusal.errors.as_slice(), [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e))] if e.required_balance == balance + reads.processing_fee),
            "{refusal:?}"
        );
        set_balance(platform, &a, balance + reads.processing_fee);
        let priced = submit(platform, level);
        assert!(priced.is_valid(), "{priced:?}");
        let data = priced.into_data().unwrap();
        let mut expected = unmetered.fee_result.unwrap();
        expected.checked_add_assign(reads.clone()).unwrap();
        assert_eq!(data.fee_result, Some(expected));
        assert_eq!(data.gas_wanted, unmetered.gas_wanted + reads.processing_fee);
    }
    for data in stale_results {
        assert!(data.fee_result.is_none());
        assert_eq!(data.gas_wanted, 0);
    }

    // A block reads the anchor before the nullifiers, so a spend failing both is refused for
    // the anchor, here too.
    let ops = Drive::insert_token_pool_nullifiers(id.to_buffer(), &spent, &v).unwrap();
    stale
        .drive
        .apply_batch_low_level_drive_operations(None, None, ops, &mut vec![], &v.drive)
        .unwrap();
    for nullifier in &spent {
        assert!(nullifier_is_spent(stale, id, nullifier));
    }
    for level in [FirstTimeCheck, Recheck] {
        let rejected = submit(stale, level);
        assert!(
            matches!(
                rejected.errors.as_slice(),
                [ConsensusError::StateError(StateError::InvalidAnchorError(error))]
                    if error.anchor() == anchor.to_bytes()
            ),
            "{level:?}: {rejected:?}"
        );
    }
}

/// The split form of a batch of one item is admitted on the path of every other split
/// transition, not the multi-item one above, and has to read the pool as that one does.
#[tokio::test]
async fn should_refuse_a_stale_anchor_unpaid_and_meter_the_pool_reads_of_a_split_form_batch_of_one_item(
) {
    let v = PlatformVersion::latest();
    let (platforms, a, _, id, contract) = pool(false);
    commit(&platforms, a.shield(id, contract, 10_000, 2).await, None);
    let [platform, stale] = &platforms;
    let (fvk, ask, _) = spend_keys();
    let (note, anchor, path) = spendable_note(6_000, 11);
    insert_token_pool_anchor(platform, id, &anchor);
    let raw = build_split_token_shielded_transfer_transition(
        id,
        a.id,
        contract,
        0,
        vec![spendable(note, path)],
        &wallet_address(),
        2_000,
        &wallet_address(),
        &fvk,
        &ask,
        anchor,
        [3; 36],
        &a.key,
        3,
        0,
        &a.signer,
        &Prover,
        v,
    )
    .await
    .unwrap();
    let DecodedStateTransition::Split(SplitStateTransition::V0(split)) =
        raw.decode(None, v).unwrap()
    else {
        panic!("expected the split form")
    };
    let StateTransition::Batch(BatchTransition::V1(batch)) = &split.transition else {
        panic!("expected a batch")
    };
    let [BatchedTransition::Token(TokenTransition::ShieldedTransfer(
        TokenShieldedTransferTransition::V0(spend),
    ))] = batch.transitions.as_slice()
    else {
        panic!("expected one shielded transfer")
    };
    assert_eq!(spend.anchor, anchor.to_bytes());
    let nullifiers: Vec<[u8; 32]> = spend
        .actions
        .iter()
        .map(|action| action.nullifier)
        .collect();
    let witness = raw.witness.as_deref().unwrap();

    // The pool of this node does not hold the anchor the spend was built on.
    let code = assert_stale_anchor_is_refused_unpaid(
        stale,
        &raw.transaction,
        witness,
        anchor.to_bytes(),
        v,
    );
    let (_, _, _, charged) = apply(
        stale,
        &split,
        &SplitStateTransitionAuthorization::new(&split, v),
        false,
        v,
    )
    .unwrap();
    assert!(
        matches!(
            charged.as_slice(),
            [ConsensusError::StateError(StateError::InvalidAnchorError(error))]
                if error.anchor() == anchor.to_bytes()
        ),
        "{charged:?}"
    );
    assert_eq!(charged[0].code(), code);

    // The pool of this one does: the same batch is admitted and pays for the reads.
    let reads = pool_reads_fee(platform, id, &anchor.to_bytes(), &nullifiers, v);
    assert_pool_reads_are_metered(platform, a.id, &raw.transaction, witness, &reads, v);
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
    let v = batch_version();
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

/// A signer who holds the floor of a batch with a bundle and its archive fee, and no more, could
/// not pay for a refusal of it, so its state is validated once its fee is estimated: the pool's
/// side against the state, the bundle where check tx verifies every bundle
#[tokio::test]
async fn should_admit_a_sponsored_bundle_whose_signer_could_not_pay_for_a_refusal() {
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
    let split = split_card_payment(
        &platforms,
        &buyer,
        &contract,
        id,
        GasFeesPaidBy::ContractOwner,
        CARD_COST,
    )
    .await;
    let v = batch_version();
    let archive = archive_fee(
        ArchiveBytes {
            tx_bytes: split.transaction.len() as u64,
            declared_witness_bytes: split.witness.as_ref().unwrap().len() as u64,
        },
        &v,
    )
    .unwrap();
    let floor = compute_shielded_verification_fee(2, &v).unwrap()
        + v.fee_version
            .state_transition_min_fees
            .document_batch_sub_transition
        + archive;
    set_balance(&platforms[0], &buyer, floor);
    let signer = platforms[0]
        .drive
        .fetch_identity_with_balance(buyer.id.to_buffer(), None, &v)
        .unwrap()
        .unwrap();
    assert!(
        !decode(&split)
            .transition
            .relies_on_gas_sponsor_to_pay(&signer, archive, &v)
            .unwrap(),
        "the check on the floor leaves this signer to the one on the estimate"
    );
    for level in [FirstTimeCheck, Recheck] {
        let result = check(
            &platforms[0],
            &split.transaction,
            split.witness.as_ref().unwrap(),
            level,
            &v,
        )
        .unwrap();
        assert!(result.is_valid(), "{level:?}: {result:?}");
    }
}
