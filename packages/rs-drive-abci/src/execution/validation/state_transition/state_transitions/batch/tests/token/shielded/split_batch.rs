//! Execute the same authorized batch on independent stores with and without its sidecar.
use super::document_shielded_token_payment_tests::{
    banned_card_writer, card_game_contract, random_card, CARD_COST, SHIELDED,
};
use super::gas_sponsored_bundle::sponsoring_card_game_contract;
use super::token_pool_outputs_only_copy_tests::token_for_sale;
use super::token_pool_paid_transitions_tests::{spendable, wallet_address, Prover};
use super::token_shielded_pool_tests::{
    bundle_params, enable_shielded_pool, insert_token_pool_anchor, platform_with_latest_version,
    pool_balance, process, spend_keys, spendable_note,
};
use super::*;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::validation::state_transition::authorization::split_authorization_tests::check_tx::{check, unpaid};
use crate::execution::validation::state_transition::authorization::{
    split_authorization_tests::{apply, apply_checked, archive_pair, assert_unpaid, decode, sign},
    tests::WitnessOmitted,
    ExecutionInput, SplitStateTransitionAuthorization, SplitAuthorizationOutcome,
};
use crate::execution::validation::state_transition::processor::v1::tests::signed_with;
use crate::execution::validation::state_transition::test_helpers::get_proving_key;
use crate::execution::validation::state_transition::shielded_common::ShieldedBundleVerificationFailure::{ProofInvalid, SignatureInvalid};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use dpp::tokens::calculate_token_id;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v1::TokenDistributionRulesV1Setters;
use dpp::data_contract::associated_token::token_once_per_identity_distribution::{
    v0::TokenOncePerIdentityDistributionV0, TokenOncePerIdentityDistribution,
};
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::IdentityPublicKey;
use dpp::shielded::builder::{
    build_split_document_shielded_token_payment_transition,
    build_split_token_burn_from_pool_group_confirmation,
    build_split_token_burn_from_pool_transition, build_split_token_claim_to_pool_transition,
    build_split_token_direct_purchase_to_pool_transition,
    build_split_token_mint_to_pool_group_confirmation, build_split_token_mint_to_pool_transition,
    build_split_token_shield_transition, build_split_token_shielded_transfer_transition,
    build_split_token_unshield_transition, build_token_mint_to_pool_transition,
};
use dpp::shielded::{
    compute_shielded_verification_fee, split_group_bundle_sighash, OrchardBundleParams,
};
use dpp::state_transition::batch_transition::{
    batched_transition::{BatchedTransition, DocumentTransition, TokenTransition},
    document_create_transition::DocumentCreateTransition,
    token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods,
    TokenBurnFromPoolTransition, TokenMintToPoolTransition, TokenShieldTransition, TokenMintTransition,
};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb_commitment_tree::{Anchor, Builder, BundleType, DashMemo, Flags, NoteValue};
use platform_version::version::mocks::{v7_test::TEST_PLATFORM_V7, v8_test::TEST_PLATFORM_V8};
use platform_version::version::v16::PLATFORM_V16;
use simple_signer::signer::SimpleSigner;

type Platform = TempPlatform<MockCoreRPCLike>;
const VERSION: &PlatformVersion = &TEST_PLATFORM_V8;

fn commit(platforms: &[Platform; 2], raw: RawStateTransition, paid: Option<u32>) {
    commit_checked(platforms, raw, paid, |_| {});
}

fn commit_checked(
    platforms: &[Platform; 2],
    mut raw: RawStateTransition,
    paid: Option<u32>,
    inspect: impl Fn(&ExecutionEvent),
) -> FeeResult {
    let full = decode(&raw);
    raw.witness = None;
    let pruned = decode(&raw);
    let full_input = ExecutionInput::from_split_form(&full, VERSION).unwrap();
    let pruned_input = ExecutionInput::from_split_form(&pruned, VERSION).unwrap();
    assert_eq!(full_input, pruned_input);
    assert_eq!(
        full_input.state_transition().serialize_to_bytes().unwrap(),
        pruned_input
            .state_transition()
            .serialize_to_bytes()
            .unwrap()
    );
    for version in [&PLATFORM_V16, &TEST_PLATFORM_V7] {
        assert!(ExecutionInput::from_split_form(&full, version).is_err());
        assert!(ExecutionInput::from_split_form(&pruned, version).is_err());
    }
    archive_pair(&platforms[0], &full, &pruned, paid.is_none(), false);
    let result = apply_checked(
        &platforms[0],
        &full_input,
        &SplitStateTransitionAuthorization::new(&full, VERSION),
        paid.is_none(),
        |event, _| inspect(event),
        VERSION,
    )
    .unwrap();
    let replay = apply_checked(
        &platforms[1],
        &pruned_input,
        &WitnessOmitted,
        paid.is_none(),
        |event, _| inspect(event),
        VERSION,
    )
    .unwrap();
    assert_eq!(result, replay, "fees, committed roots and errors");
    assert_eq!(
        result.3.iter().map(ErrorWithCode::code).collect::<Vec<_>>(),
        paid.into_iter().collect::<Vec<_>>()
    );
    result.1
}

fn nonce(p: &Platform, id: Identifier, contract: Identifier) -> u64 {
    p.drive
        .fetch_identity_contract_nonce(id.to_buffer(), contract.to_buffer(), true, None, VERSION)
        .unwrap()
        .unwrap_or_default()
        & IDENTITY_NONCE_VALUE_FILTER
}

fn token(st: &mut StateTransition) -> &mut TokenTransition {
    let StateTransition::Batch(BatchTransition::V1(batch)) = st else {
        panic!("expected batch")
    };
    let [BatchedTransition::Token(token)] = &mut batch.transitions[..] else {
        panic!("expected token")
    };
    token
}

struct Wallet {
    id: Identifier,
    signer: SimpleSigner,
    key: IdentityPublicKey,
}

impl Wallet {
    fn new(platform: &mut Platform, seed: u64) -> Self {
        let (owner, signer, key) = setup_identity(platform, seed, dash_to_credits!(2.0));
        Self {
            id: owner.id(),
            signer,
            key,
        }
    }

    async fn shield(
        &self,
        id: Identifier,
        contract: Identifier,
        amount: u64,
        nonce: u64,
    ) -> RawStateTransition {
        build_split_token_shield_transition(
            id,
            self.id,
            contract,
            0,
            &wallet_address(),
            amount,
            [1; 36],
            None,
            &self.key,
            nonce,
            0,
            &self.signer,
            &Prover,
            VERSION,
        )
        .await
        .unwrap()
    }
}

fn pool(group: bool) -> ([Platform; 2], Wallet, Wallet, Identifier, Identifier) {
    let mut platforms = [
        platform_with_latest_version(),
        platform_with_latest_version(),
    ];
    let [(a, b, id, contract), _] = platforms.each_mut().map(|p| {
        let a = Wallet::new(p, 231);
        let b = Wallet::new(p, 232);
        let groups = group.then(|| {
            [(
                0,
                Group::V0(GroupV0 {
                    members: [(a.id, 1), (b.id, 1)].into(),
                    required_power: 2,
                }),
            )]
            .into()
        });
        let (contract, id) = create_token_contract_with_owner_identity(
            p,
            a.id,
            Some(|config: &mut TokenConfiguration| {
                enable_shielded_pool(config);
                if group {
                    let rules = ChangeControlRules::V0(ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::NoOne,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    });
                    config.set_manual_minting_rules(rules.clone());
                    config.set_manual_burning_rules(rules);
                } else {
                    config
                        .distribution_rules_mut()
                        .set_once_per_identity_distribution(Some(
                            TokenOncePerIdentityDistribution::V0(
                                TokenOncePerIdentityDistributionV0 { amount: 445 },
                            ),
                        ));
                }
            }),
            None,
            groups,
            None,
            PlatformVersion::latest(),
        );
        (a, b, id, contract.id())
    });
    (platforms, a, b, id, contract)
}

#[tokio::test]
async fn should_check_tx_bundle_signatures_before_reserving_the_contract_nonce() {
    let ([platform, _], owner, _, id, contract) = pool(false);
    let raw = owner.shield(id, contract, 10_000, 2).await;
    for binding in [true, false] {
        let mut st = decode(&raw).transition;
        let TokenTransition::Shield(TokenShieldTransition::V0(t)) = token(&mut st) else {
            panic!("expected a token shield")
        };
        if binding {
            t.binding_signature[0] ^= 1;
        } else {
            t.actions[0].spend_auth_sig[0] ^= 1;
        }
        let copy = RawStateTransition::split(&st, None, VERSION).unwrap();
        assert_eq!(decode(&copy).signed_part, decode(&raw).signed_part);
        assert_ne!(copy.id(), raw.id());
        let response = check(&platform, &copy, FirstTimeCheck, VERSION);
        assert_eq!(response.code, 40902);
        unpaid(response);
        assert!(platform
            .check_tx_proof_verifier
            .admitted_keys(copy.id(), VERSION.protocol_version)
            .is_none());
    }
    assert_eq!(check(&platform, &raw, FirstTimeCheck, VERSION).code, 0);
    let _capacity = platform
        .check_tx_proof_verifier
        .try_acquire(usize::MAX)
        .unwrap();
    assert_eq!(check(&platform, &raw, Recheck, VERSION).code, 0);
}

#[tokio::test]
async fn should_refuse_bad_split_batch_witnesses_unpaid_and_commit_shield_and_spends() {
    let (platforms, a, b, id, contract) = pool(false);
    let raw = a.shield(id, contract, 10_000, 2).await;
    let before = nonce(&platforms[0], a.id, contract);
    for field in 0..4 {
        let mut st = decode(&raw).transition;
        let TokenTransition::Shield(TokenShieldTransition::V0(t)) = token(&mut st) else {
            unreachable!()
        };
        match field {
            0 => t.actions[0].spend_auth_sig[0] ^= 1,
            1 => t.binding_signature[0] ^= 1,
            2 => {
                t.proof[0] ^= 1;
                st = sign(st, &a.signer, &a.key).await;
            }
            _ => {
                st.set_signature(vec![0; 65].into());
            }
        }
        let bad = decode(&RawStateTransition::split(&st, None, VERSION).unwrap());
        let refusal = assert_unpaid(&platforms[0], &bad);
        if field == 3 {
            assert_matches!(refusal, ConsensusError::SignatureError(_));
        } else {
            assert_matches!(
                refusal,
                ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
            );
        }
        assert_eq!(nonce(&platforms[0], a.id, contract), before);
    }
    let mut replay = decode(&raw);
    commit(&platforms, raw, None);
    // A consumed nonce refuses the batch before the bad bundle signature is checked.
    let TokenTransition::Shield(TokenShieldTransition::V0(t)) = token(&mut replay.transition)
    else {
        unreachable!()
    };
    t.binding_signature[0] ^= 1;
    assert_matches!(
        assert_unpaid(&platforms[0], &replay),
        ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
    );
    let (fvk, ask, _) = spend_keys();
    for n in 3..=4 {
        let (note, anchor, path) = spendable_note(6_000, n);
        for p in &platforms {
            insert_token_pool_anchor(p, id, &anchor);
        }
        let spends = vec![spendable(note, path)];
        let raw = if n == 3 {
            build_split_token_unshield_transition(
                id,
                a.id,
                contract,
                0,
                spends,
                b.id,
                1_000,
                &wallet_address(),
                &fvk,
                &ask,
                anchor,
                [2; 36],
                &a.key,
                n.into(),
                0,
                &a.signer,
                &Prover,
                VERSION,
            )
            .await
        } else {
            build_split_token_shielded_transfer_transition(
                id,
                a.id,
                contract,
                0,
                spends,
                &wallet_address(),
                2_000,
                &wallet_address(),
                &fvk,
                &ask,
                anchor,
                [3; 36],
                &a.key,
                n.into(),
                0,
                &a.signer,
                &Prover,
                VERSION,
            )
            .await
        }
        .unwrap();
        commit(&platforms, raw, None);
    }
    assert_eq!(pool_balance(&platforms[0], id), 9_000);
    commit(
        &platforms,
        a.shield(id, contract, 100_001, 5).await,
        Some(40700),
    );
    assert_eq!(nonce(&platforms[0], a.id, contract), 5);
}

#[tokio::test]
async fn should_charge_a_stale_split_batch_claim_and_accept_the_resolved_amount() {
    let (platforms, a, _, id, contract) = pool(false);
    for (n, amount, paid) in [(2, 444, Some(40727)), (3, 445, None)] {
        let raw = build_split_token_claim_to_pool_transition(
            id,
            a.id,
            contract,
            0,
            &wallet_address(),
            amount,
            TokenDistributionType::OncePerIdentity,
            None,
            [4; 36],
            None,
            None,
            &a.key,
            n,
            0,
            &a.signer,
            &Prover,
            VERSION,
        )
        .await
        .unwrap();
        commit(&platforms, raw, paid);
        assert_eq!(nonce(&platforms[0], a.id, contract), n);
        assert_eq!(
            pool_balance(&platforms[0], id),
            if paid.is_some() { 0 } else { amount }
        );
    }
}

#[tokio::test]
async fn should_commit_split_batch_purchase() {
    let mut platforms = [
        platform_with_latest_version(),
        platform_with_latest_version(),
    ];
    let [a, _] = platforms.each_mut().map(|p| Wallet::new(p, 241));
    let price = dash_to_credits!(0.01);
    let (_, contract, id) =
        token_for_sale(&mut platforms[0], 242, price, PlatformVersion::latest()).await;
    token_for_sale(&mut platforms[1], 242, price, PlatformVersion::latest()).await;
    let raw = build_split_token_direct_purchase_to_pool_transition(
        id,
        a.id,
        contract,
        0,
        &wallet_address(),
        3,
        3 * price,
        [5; 36],
        None,
        &a.key,
        1,
        0,
        &a.signer,
        &Prover,
        VERSION,
    )
    .await
    .unwrap();
    commit(&platforms, raw, None);
    assert_eq!(pool_balance(&platforms[0], id), 3);
}

async fn split_card_payment(
    platforms: &[Platform; 2],
    buyer: &Wallet,
    contract: &DataContract,
    id: Identifier,
    gas_fees_paid_by: GasFeesPaidBy,
    amount: u64,
) -> RawStateTransition {
    commit(
        platforms,
        buyer.shield(id, contract.id(), SHIELDED, 1).await,
        None,
    );
    let ty = contract.document_type_for_name("card").unwrap();
    let (doc, entropy) = random_card(&mut StdRng::seed_from_u64(252), ty, buyer.id, 2, VERSION);
    let doc =
        DocumentCreateTransition::from_document(doc, ty, entropy.0, None, 2, VERSION, None, None)
            .unwrap();
    let (note, anchor, path) = spendable_note(SHIELDED, 6);
    for p in platforms {
        insert_token_pool_anchor(p, id, &anchor);
    }
    let (fvk, ask, _) = spend_keys();
    build_split_document_shielded_token_payment_transition(
        buyer.id,
        DocumentTransition::Create(doc),
        TokenPaymentInfoV0 {
            maximum_token_cost: Some(CARD_COST),
            gas_fees_paid_by,
            ..Default::default()
        },
        vec![spendable(note, path)],
        amount,
        &wallet_address(),
        &fvk,
        &ask,
        anchor,
        [6; 36],
        ty.security_level_requirement(),
        &buyer.key,
        0,
        &buyer.signer,
        &Prover,
        VERSION,
    )
    .await
    .unwrap()
}

async fn check_document_payment(
    platforms: &[Platform; 2],
    buyer: &Wallet,
    contract: &DataContract,
    id: Identifier,
    amount: u64,
    refusal: Option<u32>,
) {
    let raw = split_card_payment(
        platforms,
        buyer,
        contract,
        id,
        GasFeesPaidBy::DocumentOwner,
        amount,
    )
    .await;
    let fee = compute_shielded_verification_fee(2, VERSION).unwrap();
    let charged = commit_checked(platforms, raw, refusal, |event| {
        let ExecutionEvent::Paid {
            execution_operations,
            ..
        } = event
        else {
            panic!("expected a paid document transition")
        };
        let charges = execution_operations
            .iter()
            .filter(|op| {
                matches!(op, ValidationOperation::PrecalculatedOperation(cost) if cost.processing_fee == fee)
            })
            .count();
        assert_eq!(charges, 1, "one verified document payment");
    });
    assert!(charged.processing_fee >= fee);
    assert_eq!(
        pool_balance(&platforms[0], id),
        if refusal.is_some() {
            SHIELDED
        } else {
            SHIELDED - CARD_COST
        }
    );
}

#[tokio::test]
async fn should_charge_a_split_document_payment_once_on_success_and_after_a_cost_mismatch() {
    for (amount, refusal) in [(CARD_COST, None), (CARD_COST - 1, Some(40724))] {
        let mut platforms = [
            platform_with_latest_version(),
            platform_with_latest_version(),
        ];
        let [(buyer, contract, id), _] = platforms.each_mut().map(|p| {
            let owner = Wallet::new(p, 251);
            let buyer = Wallet::new(p, 252);
            let (contract, id) =
                card_game_contract(p, owner.id, true, true, PlatformVersion::latest());
            add_tokens_to_identity(p, id, buyer.id, SHIELDED);
            (buyer, contract, id)
        });
        check_document_payment(&platforms, &buyer, &contract, id, amount, refusal).await;
    }
}

#[tokio::test]
async fn should_charge_a_split_document_payment_once_on_moderation_refusal() {
    let mut platforms = [
        platform_with_latest_version(),
        platform_with_latest_version(),
    ];
    let (contract, writer, signer, key) = banned_card_writer(&mut platforms[0]).await;
    banned_card_writer(&mut platforms[1]).await;
    let buyer = Wallet {
        id: writer.id(),
        signer,
        key,
    };
    let id = calculate_token_id(contract.id().as_bytes(), 0).into();
    for p in &platforms {
        add_tokens_to_identity(p, id, buyer.id, SHIELDED);
    }
    check_document_payment(&platforms, &buyer, &contract, id, CARD_COST, Some(41107)).await;
}

#[tokio::test]
async fn should_refuse_a_split_batch_unpaid_when_the_strict_sponsor_is_one_credit_short() {
    let compute_fee = compute_shielded_verification_fee(2, VERSION).unwrap();
    let balance = compute_fee - 1;
    let mut platforms = [
        platform_with_latest_version(),
        platform_with_latest_version(),
    ];
    let [(buyer, contract, id), _] = platforms.each_mut().map(|p| {
        let (owner, _, _) = setup_identity(p, 251, balance);
        let buyer = Wallet::new(p, 252);
        let (contract, id) = sponsoring_card_game_contract(p, owner.id(), VERSION);
        add_tokens_to_identity(p, id, buyer.id, SHIELDED);
        (buyer, contract, id)
    });
    let mut raw = split_card_payment(
        &platforms,
        &buyer,
        &contract,
        id,
        GasFeesPaidBy::ContractOwner,
        CARD_COST,
    )
    .await;
    let full = decode(&raw);
    raw.witness = None;
    let pruned = decode(&raw);
    let StateTransition::Batch(batch) = &full.transition else {
        panic!("expected a document batch");
    };
    assert_matches!(batch, BatchTransition::V1(batch) if batch.transitions.len() == 1);
    assert_eq!(
        batch.shielded_bundle_compute_fee(VERSION).unwrap(),
        compute_fee
    );
    for p in &platforms {
        assert_eq!(nonce(p, buyer.id, contract.id()), 1);
    }

    let refusal = assert_unpaid(&platforms[0], &full);
    let replay = apply(&platforms[1], &pruned, &WitnessOmitted, true, VERSION).unwrap_err();
    assert_eq!(refusal, replay);
    assert_matches!(
        refusal,
        ConsensusError::StateError(StateError::GasSponsorInsufficientBalanceError(error))
            if error.sponsor_id() == &contract.owner_id()
                && error.balance() == balance
                && error.required_balance() == compute_fee
    );
    for p in &platforms {
        assert_eq!(nonce(p, buyer.id, contract.id()), 1);
        assert_eq!(pool_balance(p, id), SHIELDED);
    }
}

// Prove a different set of outputs and sign it for an existing action. The witness is
// authorized, so only the digest saved in state can reject this confirmation.
fn replacement_mints(amount: u64, action_id: Identifier) -> [OrchardBundleParams; 2] {
    let mut rng = StdRng::seed_from_u64(255);
    let mut builder = Builder::<DashMemo>::new(
        BundleType::Transactional {
            flags: Flags::SPENDS_DISABLED,
            bundle_required: false,
        },
        Anchor::empty_tree(),
    );
    builder
        .add_output(None, spend_keys().2, NoteValue::from_raw(amount), [0; 36])
        .unwrap();
    let proved = builder
        .build::<i64>(&mut rng)
        .unwrap()
        .unwrap()
        .0
        .create_proof(get_proving_key(), &mut rng)
        .unwrap();
    let mut sign = |hash| {
        bundle_params(
            &proved
                .clone()
                .apply_signatures(&mut rng, hash, &[])
                .unwrap(),
        )
        .0
    };
    let proof = sign([0; 32]).proof;
    [true, false].map(|corrupt| {
        let mut proof = proof.clone();
        if corrupt {
            proof[0] ^= 1;
        }
        let hash = split_group_bundle_sighash(
            &proved.commitment().into(),
            action_id.as_bytes(),
            &hash_single(&proof),
        );
        OrchardBundleParams {
            proof,
            ..sign(hash)
        }
    })
}

// Group witnesses can be reused in another batch. This exercises the verifier's
// slot order independently of the current one-member structure limit.
async fn check_all_slots(mint: &RawStateTransition, burn: &RawStateTransition, owner: &Wallet) {
    let mut st = decode(mint).transition;
    let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
        unreachable!()
    };
    batch
        .transitions
        .push(BatchedTransition::Token(TokenTransition::Mint(
            TokenMintTransition::default(),
        )));
    let StateTransition::Batch(BatchTransition::V1(burn)) = decode(burn).transition else {
        unreachable!()
    };
    batch.transitions.extend(burn.transitions);
    let st = sign(st, &owner.signer, &owner.key).await;
    let mut pair = decode(&RawStateTransition::split(&st, None, VERSION).unwrap());
    let hashes = pair.bundle_sighashes().unwrap();
    assert_ne!(hashes[0], hashes[1]);
    let input = ExecutionInput::from_split_form(&pair, VERSION).unwrap();
    assert_eq!(
        input
            .group_actions_digests()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [0, 2]
    );
    let authorize = |pair: &_| {
        SplitStateTransitionAuthorization::new(pair, VERSION)
            .authorize_detailed(input.state_transition(), VERSION)
            .unwrap()
    };
    assert_eq!(authorize(&pair), SplitAuthorizationOutcome::Authorized);
    let StateTransition::Batch(BatchTransition::V1(batch)) = &mut pair.transition else {
        unreachable!()
    };
    let BatchedTransition::Token(TokenTransition::BurnFromPool(TokenBurnFromPoolTransition::V0(
        last,
    ))) = &mut batch.transitions[2]
    else {
        unreachable!()
    };
    last.binding_signature[0] ^= 1;
    assert_eq!(
        authorize(&pair),
        SplitAuthorizationOutcome::InvalidBundle(SignatureInvalid)
    );
}

#[tokio::test]
async fn should_commit_split_batch_mint_and_burn_solo_and_with_group_confirmations() {
    for group in [false, true] {
        let (platforms, a, b, id, contract) = pool(group);
        let status =
            || group.then_some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0));
        let mint = build_split_token_mint_to_pool_transition(
            id,
            a.id,
            contract,
            0,
            &wallet_address(),
            10_000,
            [1; 36],
            None,
            None,
            status(),
            &a.key,
            2,
            0,
            &a.signer,
            &Prover,
            VERSION,
        )
        .await
        .unwrap();
        let group_mint = group.then(|| mint.clone());
        if group {
            let mut split = decode(&mint);
            let input = ExecutionInput::from_split_form(&split, VERSION).unwrap();
            let TokenTransition::MintToPool(proposal) = token(&mut split.transition) else {
                unreachable!()
            };
            let digest = proposal.split_bundle_digest().unwrap();
            assert_eq!(input.group_actions_digests().get(&0), Some(&digest));
            let action_id = proposal.calculate_split_action_id(a.id).unwrap();
            let TokenMintToPoolTransition::V0(t) = proposal;
            let mut info = t.base.using_group_info().unwrap();
            assert_eq!(info.action_id, action_id);
            info.action_is_proposer = false;
            let bundle = OrchardBundleParams {
                actions: t.actions.clone(),
                anchor: t.anchor,
                proof: t.proof.clone(),
                binding_signature: t.binding_signature,
            };
            let mut pruned = mint.clone();
            pruned.witness = None;
            let mut unknown = VERSION.clone();
            unknown
                .drive_abci
                .validation_and_processing
                .state_transitions
                .batch_state_transition
                .token_mint_to_pool_transition_structure_validation = 99;
            for (raw, malformed) in [(&mint, 0), (&pruned, 0), (&mint, 1), (&pruned, 1)] {
                let mut invalid = decode(raw);
                let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) =
                    token(&mut invalid.transition)
                else {
                    unreachable!()
                };
                if malformed == 0 {
                    t.amount = u64::MAX;
                } else {
                    t.actions[0].encrypted_note.pop();
                }
                assert_matches!(
                    ExecutionInput::from_split_form(&invalid, &unknown),
                    Err(ProtocolError::UnknownVersionMismatch { received: 99, .. })
                );
                let ProtocolError::ConsensusError(err) =
                    ExecutionInput::from_split_form(&invalid, VERSION).unwrap_err()
                else {
                    panic!("expected an unpaid consensus refusal");
                };
                if malformed == 0 {
                    assert_matches!(
                        *err,
                        ConsensusError::BasicError(BasicError::InvalidTokenAmountError(_))
                    );
                } else {
                    assert_matches!(
                        *err,
                        ConsensusError::BasicError(
                            BasicError::ShieldedEncryptedNoteSizeMismatchError(_)
                        )
                    );
                }
            }
            commit(&platforms, mint, None);
            assert_eq!(pool_balance(&platforms[0], id), 0);
            let confirm = |bundle, info, n| {
                build_split_token_mint_to_pool_group_confirmation(
                    id, b.id, contract, 0, 10_000, bundle, info, &b.key, n, 0, &b.signer, VERSION,
                )
            };
            let wrong = confirm(
                bundle.clone(),
                GroupStateTransitionInfo {
                    action_id: Identifier::from([55; 32]),
                    ..info
                },
                1,
            )
            .await
            .unwrap();
            assert_matches!(
                assert_unpaid(&platforms[0], &decode(&wrong)),
                ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
            );
            let [bad_proof, replacement] = replacement_mints(10_000, action_id);
            let invalid = decode(&confirm(bad_proof, info, 1).await.unwrap());
            let input = ExecutionInput::from_split_form(&invalid, VERSION).unwrap();
            assert_eq!(
                SplitStateTransitionAuthorization::new(&invalid, VERSION)
                    .authorize_detailed(input.state_transition(), VERSION)
                    .unwrap(),
                SplitAuthorizationOutcome::InvalidBundle(ProofInvalid)
            );
            assert_matches!(
                assert_unpaid(&platforms[0], &invalid),
                ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
            );
            let changed = confirm(replacement, info, 1).await.unwrap();
            commit(&platforms, changed, Some(40804));
            assert_eq!(nonce(&platforms[0], b.id, contract), 1);
            let confirmation = confirm(bundle, info, 2).await.unwrap();
            let legacy = signed_with(decode(&confirmation).transition, &b.signer, &b.key).await;
            assert_batch_outcome(&platforms[0], &legacy, Some(40804));
            commit(&platforms, confirmation, None);
        } else {
            commit(&platforms, mint, None);
        }
        assert_eq!(pool_balance(&platforms[0], id), 10_000);
        let (fvk, ask, _) = spend_keys();
        let (note, anchor, path) = spendable_note(6_000, 9);
        for p in &platforms {
            insert_token_pool_anchor(p, id, &anchor);
        }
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
            status(),
            &a.key,
            3,
            0,
            &a.signer,
            &Prover,
            VERSION,
        )
        .await
        .unwrap();
        if let Some(mint) = group_mint {
            check_all_slots(&mint, &burn, &a).await;
            let mut split = decode(&burn);
            let input = ExecutionInput::from_split_form(&split, VERSION).unwrap();
            let TokenTransition::BurnFromPool(proposal) = token(&mut split.transition) else {
                unreachable!()
            };
            assert_eq!(
                input.group_actions_digests().get(&0),
                Some(&proposal.split_bundle_digest().unwrap())
            );
            let action_id = proposal.calculate_split_action_id(a.id).unwrap();
            let TokenBurnFromPoolTransition::V0(t) = proposal;
            let mut info = t.base.using_group_info().unwrap();
            assert_eq!(info.action_id, action_id);
            info.action_is_proposer = false;
            let bundle = OrchardBundleParams {
                actions: t.actions.clone(),
                anchor: t.anchor,
                proof: t.proof.clone(),
                binding_signature: t.binding_signature,
            };
            commit(&platforms, burn, None);
            assert_eq!(pool_balance(&platforms[0], id), 10_000);
            let confirmation = build_split_token_burn_from_pool_group_confirmation(
                id, b.id, contract, 0, 4_000, bundle, info, &b.key, 3, 0, &b.signer, VERSION,
            )
            .await
            .unwrap();
            commit(&platforms, confirmation, None);
        } else {
            commit(&platforms, burn, None);
        }
        assert_eq!(pool_balance(&platforms[0], id), 6_000);
    }
}

#[tokio::test]
async fn should_refuse_a_split_batch_confirmation_of_a_legacy_proposal() {
    let (platforms, a, b, id, contract) = pool(true);
    let mut legacy = build_token_mint_to_pool_transition(
        id,
        a.id,
        contract,
        0,
        &wallet_address(),
        100,
        [1; 36],
        None,
        None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
        &a.key,
        2,
        0,
        &a.signer,
        &Prover,
        PlatformVersion::latest(),
    )
    .await
    .unwrap();
    for p in &platforms {
        assert_matches!(
            process(p, &legacy).execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
    }
    let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(t)) = token(&mut legacy) else {
        unreachable!()
    };
    let mut info = t.base.using_group_info().unwrap();
    info.action_is_proposer = false;
    let confirm = |bundle| {
        build_split_token_mint_to_pool_group_confirmation(
            id, b.id, contract, 0, 100, bundle, info, &b.key, 1, 0, &b.signer, VERSION,
        )
    };
    let old = confirm(OrchardBundleParams {
        actions: t.actions.clone(),
        anchor: t.anchor,
        proof: t.proof.clone(),
        binding_signature: t.binding_signature,
    })
    .await
    .unwrap();
    assert_matches!(
        assert_unpaid(&platforms[0], &decode(&old)),
        ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
    );
    let [_, new] = replacement_mints(100, info.action_id);
    commit(&platforms, confirm(new).await.unwrap(), Some(40804));
    assert_eq!(pool_balance(&platforms[0], id), 0);
}
