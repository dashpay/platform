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
use crate::error::{execution::ExecutionError, Error};
use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::with_batch_item_processing_overrun;
use crate::execution::types::batch_phase::BatchPhase;
use crate::execution::validation::state_transition::authorization::batch_shielded_bundle_tests::{BUNDLE_CHECKS, PUBLIC_INPUT_MEMBER};
use crate::execution::validation::state_transition::authorization::{
    split_authorization_tests::{apply, apply_checked, archive_pair, assert_unpaid, decode, sign},
    tests::WitnessOmitted,
    BatchBundleToCheck, BatchShieldedBundleAuthorization, ExecutionInput, SplitStateTransitionAuthorization, SplitAuthorizationOutcome,
};
use crate::execution::validation::state_transition::processor::v1::tests::{note_create, signed_with, state_at};
use crate::execution::validation::state_transition::test_helpers::get_proving_key;
use crate::execution::validation::state_transition::shielded_common::ShieldedBundleVerificationFailure::{ProofInvalid, SignatureInvalid};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use dpp::serialization::Signable;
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
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::IdentityPublicKey;
use crate::execution::validation::state_transition::tests::setup_identity_without_adding_it;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::state_transition::batch_transition::token_base_transition::{TokenBaseTransition, v0::TokenBaseTransitionV0};
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::v0::{TokenMintToPoolTransitionV0, v0_methods::TokenMintToPoolTransitionV0Methods};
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
    compute_platform_sighash, compute_shielded_verification_fee, split_group_bundle_sighash, token_pool_output_only_extra_sighash_data, OrchardBundleParams,
};
use dpp::state_transition::batch_transition::{
    batched_transition::{multi_party_action::AllowedAsMultiPartyAction, token_transition_action_type::TokenTransitionActionType, BatchedTransition, DocumentTransition, TokenTransition},
    batched_transition::document_transition::DocumentTransitionV0Methods,
    document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods,
    document_create_transition::DocumentCreateTransition,
    token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods,
    BatchTransitionV1, TokenBurnFromPoolTransition, TokenMintToPoolTransition, TokenShieldTransition, TokenMintTransition,
};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::util::test_helpers::setup_contract;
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
    pool_with_budget(group, None)
}

fn pool_with_budget(
    group: bool,
    budget: Option<u64>,
) -> ([Platform; 2], Wallet, Wallet, Identifier, Identifier) {
    let mut platforms = [
        platform_with_latest_version(),
        platform_with_latest_version(),
    ];
    let [(a, b, id, contract), _] = platforms.each_mut().map(|p| {
        let a = if let Some(budget) = budget {
            let (mut identity, signer, key) =
                setup_identity_without_adding_it(231, dash_to_credits!(2.0));
            identity.add_public_key(key.clone().with_limits(Some(budget), None));
            let id = identity.id();
            p.drive
                .add_new_identity(
                    identity,
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    PlatformVersion::latest(),
                )
                .unwrap();
            Wallet { id, signer, key }
        } else {
            Wallet::new(p, 231)
        };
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
async fn should_charge_a_split_batch_document_payment_once_when_moderation_refuses_its_item() {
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
    let raw = split_card_payment(
        &platforms,
        &buyer,
        &contract,
        id,
        GasFeesPaidBy::DocumentOwner,
        CARD_COST,
    )
    .await;
    let recipient = Wallet::new(&mut platforms[0], 253);
    let next = batch_transfer(&buyer, &recipient, id, contract.id(), 3, 1).await;
    let mut pair = append_member(decode(&raw).transition, next);
    // Isolate replay pricing. The single-document witness does not authorize
    // the extended batch. Neither replay reads it.
    let mut processing = Vec::new();
    for payment in [true, false] {
        if !payment {
            let StateTransition::Batch(BatchTransition::V1(batch)) = &mut pair else {
                panic!()
            };
            let BatchedTransition::Document(doc) = &mut batch.transitions[0] else {
                panic!()
            };
            doc.base_mut().clear_token_payment_info();
        }
        let signed = sign(pair.clone(), &buyer.signer, &buyer.key).await;
        let tx = RawStateTransition::split(&signed, None, &batch_version()).unwrap();
        let (result, _) = run_batch(
            &platforms[0],
            &tx.transaction,
            BatchPhase::FinalizeBlock(&[]),
        );
        let [PaidConsensusError {
            item_index: Some(0),
            actual_fees,
            error,
            ..
        }] = result.as_slice()
        else {
            panic!("{result:?}")
        };
        assert_eq!(error.code(), 41107);
        // Leave out the hash of the signed bytes: the payment makes the transaction longer.
        processing.push(actual_fees.processing_fee - signed_bytes_hash_fee(tx.transaction.len()));
    }
    assert_eq!(
        processing[0] - processing[1],
        compute_shielded_verification_fee(2, VERSION).unwrap()
    );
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

fn output_bundle(amount: u64) -> ([u8; 32], impl FnMut([u8; 32]) -> OrchardBundleParams) {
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
    let commitment = proved.commitment().into();
    let sign = move |hash| {
        bundle_params(
            &proved
                .clone()
                .apply_signatures(&mut rng, hash, &[])
                .unwrap(),
        )
        .0
    };
    (commitment, sign)
}

// Prove a different set of outputs and sign it for an existing action. The witness is
// authorized, so only the digest saved in state can reject this confirmation.
fn replacement_mints(amount: u64, action_id: Identifier) -> [OrchardBundleParams; 2] {
    let (commitment, mut sign) = output_bundle(amount);
    let proof = sign([0; 32]).proof;
    [true, false].map(|corrupt| {
        let mut proof = proof.clone();
        if corrupt {
            proof[0] ^= 1;
        }
        let hash =
            split_group_bundle_sighash(&commitment, action_id.as_bytes(), &hash_single(&proof));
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

/// What the identity-signed check charges for hashing `len` bytes: the signable bytes of a
/// transition in the legacy form, the whole transaction of one in the split form.
fn signed_bytes_hash_fee(len: usize) -> u64 {
    let rates = &VERSION.fee_version.hashing;
    rates.single_sha256_base + rates.sha256_per_block * (len as u64 / 64)
}

/// [`signed_bytes_hash_fee`] of a transition in the legacy form.
fn legacy_signed_bytes_hash_fee(transition: &StateTransition) -> u64 {
    signed_bytes_hash_fee(transition.signable_bytes().unwrap().len())
}

fn batch_version() -> PlatformVersion {
    let mut version = TEST_PLATFORM_V8;
    version.system_limits.max_transitions_in_documents_batch = 3;
    version.system_limits.max_paid_rewinds_per_block = Some(1);
    version
        .drive_abci
        .methods
        .state_transition_processing
        .process_batch = Some(0);
    version
}

async fn split_group_mint(
    a: &Wallet,
    id: Identifier,
    contract: Identifier,
    nonce: u64,
) -> RawStateTransition {
    build_split_token_mint_to_pool_transition(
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
        nonce,
        0,
        &a.signer,
        &Prover,
        VERSION,
    )
    .await
    .unwrap()
}

async fn group_mints(
    a: &Wallet,
    id: Identifier,
    contract: Identifier,
    nonce: u64,
) -> (RawStateTransition, StateTransition) {
    let split = split_group_mint(a, id, contract, nonce).await;
    let legacy = build_token_mint_to_pool_transition(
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
        nonce,
        0,
        &a.signer,
        &Prover,
        PlatformVersion::latest(),
    )
    .await
    .unwrap();
    (split, legacy)
}

fn append_member(mut first: StateTransition, next: StateTransition) -> StateTransition {
    let (
        StateTransition::Batch(BatchTransition::V1(batch)),
        StateTransition::Batch(BatchTransition::V1(member)),
    ) = (&mut first, next)
    else {
        panic!("expected V1 batches")
    };
    batch.transitions.extend(member.transitions);
    first
}

fn run_batch(
    platform: &Platform,
    raw: &[u8],
    phase: BatchPhase,
) -> (Vec<StateTransitionExecutionResult>, [u8; 32]) {
    let version = batch_version();
    let state = state_at(platform, version.protocol_version);
    BUNDLE_CHECKS.set(0);
    PUBLIC_INPUT_MEMBER.set(None);
    let tx = platform.drive.grove.start_transaction();
    let result = platform
        .process_raw_state_transitions(
            phase.block(&[raw.to_vec()]),
            &state,
            &BlockInfo::default(),
            &tx,
            &version,
            phase.proposing(),
            None,
        )
        .unwrap();
    let root = platform
        .drive
        .grove
        .root_hash(Some(&tx), &version.drive.grove_version)
        .unwrap()
        .unwrap();
    (result.into_execution_results(), root)
}

#[tokio::test]
async fn should_attach_a_group_digest_before_any_early_refusal() {
    // The contract has no group zero. Its mint transforms into a nonce bump.
    let ([platform, _], a, b, id, contract) = pool(false);
    let version = batch_version();
    let (split, legacy) = group_mints(&a, id, contract, 2).await;
    let next = BatchTransition::new_token_transfer_transition(
        id,
        a.id,
        contract,
        0,
        1,
        b.id,
        None,
        None,
        None,
        &a.key,
        3,
        0,
        &a.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap();
    let legacy = signed_with(append_member(legacy, next.clone()), &a.signer, &a.key).await;
    let bytes = legacy.serialize_to_bytes().unwrap();
    let StateTransition::Batch(batch) = &legacy else {
        panic!()
    };
    let compute = batch.shielded_bundle_compute_fee(&version).unwrap();
    let assert_bump = |results: &[StateTransitionExecutionResult]| {
        assert!(
            matches!(
                results,
                [StateTransitionExecutionResult::PaidConsensusError {
                    item_index: Some(0),
                    error: ConsensusError::StateError(StateError::InvalidGroupPositionError(_)),
                    actual_fees,
                    ..
                }] if (compute..2 * compute).contains(&actual_fees.processing_fee)
            ),
            "{results:?}"
        );
    };
    assert!(
        ExecutionInput::from_legacy_form(&legacy, bytes.len() as u64, &version)
            .unwrap()
            .group_actions_digests()
            .contains_key(&0)
    );
    assert_bump(&run_batch(&platform, &bytes, false.into()).0);
    let mint = decode(&split).transition;
    let joined = sign(append_member(mint, next), &a.signer, &a.key).await;
    let raw = RawStateTransition::split(&joined, None, &version).unwrap();
    assert!(ExecutionInput::from_split_form(&decode(&raw), &version)
        .unwrap()
        .group_actions_digests()
        .contains_key(&0));
    let witnesses = [raw.witness.unwrap()];
    let paid = run_batch(
        &platform,
        &raw.transaction,
        BatchPhase::ProcessProposal(&witnesses),
    );
    assert_bump(&paid.0);
    assert_eq!(BUNDLE_CHECKS.get(), 1);
    assert_eq!(
        paid,
        run_batch(&platform, &raw.transaction, BatchPhase::FinalizeBlock(&[]))
    );
}

#[tokio::test]
async fn should_authorize_every_witness_before_the_first_paid_outcome() {
    let ([platform, _], a, _, id, contract) = pool(false);
    let version = batch_version();
    // The missing group produces a nonce bump at item zero. A later invalid
    // witness must still prevent settlement of that refusal.
    let mint = BatchTransition::new_token_mint_transition(
        id,
        a.id,
        contract,
        0,
        1,
        Some(a.id),
        None,
        Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
        &a.key,
        2,
        0,
        &a.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap();
    let mut later = decode(&split_group_mint(&a, id, contract, 3).await).transition;
    let valid = sign(
        append_member(mint.clone(), later.clone()),
        &a.signer,
        &a.key,
    )
    .await;
    let raw = RawStateTransition::split(&valid, None, &version).unwrap();
    let (control, _) = run_batch(
        &platform,
        &raw.transaction,
        BatchPhase::ProcessProposal(&[raw.witness.unwrap()]),
    );
    assert!(
        matches!(
            control.as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                item_index: Some(0),
                error: ConsensusError::StateError(StateError::InvalidGroupPositionError(_)),
                ..
            }]
        ),
        "{control:?}"
    );
    let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(inner)) = token(&mut later)
    else {
        panic!("expected mint")
    };
    inner.binding_signature[0] ^= 1;
    let bad = sign(append_member(mint, later), &a.signer, &a.key).await;
    let raw = RawStateTransition::split(&bad, None, &version).unwrap();
    let witnesses = [raw.witness.unwrap()];
    let before = platform
        .drive
        .grove
        .root_hash(None, &version.drive.grove_version)
        .unwrap()
        .unwrap();
    for phase in [
        BatchPhase::PrepareProposal(&witnesses),
        BatchPhase::ProcessProposal(&witnesses),
    ] {
        let (results, root) = run_batch(&platform, &raw.transaction, phase);
        assert!(
            matches!(
                results.as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::InvalidShieldedProofError(_))
                )]
            ),
            "{results:?}"
        );
        assert_eq!(root, before);
        assert_eq!(BUNDLE_CHECKS.get(), 1);
        assert_eq!(PUBLIC_INPUT_MEMBER.get(), None);
    }
}

#[tokio::test]
async fn should_process_batch_and_find_a_bundle_and_a_group_digest_by_the_items_position() {
    let ([platform, _], a, b, id, contract) = pool(true);
    let version = batch_version();
    let (split, legacy) = group_mints(&a, id, contract, 3).await;
    let prefix = BatchTransition::new_token_transfer_transition(
        id,
        a.id,
        contract,
        0,
        1,
        b.id,
        None,
        None,
        None,
        &a.key,
        2,
        0,
        &a.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap();
    // A whole-batch transform sorts the lower-id document before both tokens.
    let notes = setup_contract(
        &platform.drive,
        "tests/supporting_files/contract/note/note-contract-keep-history.json",
        Some([1; 32]),
        Some(a.id.to_buffer()),
        None::<fn(&mut DataContract)>,
        None,
        None,
    );
    assert!(contract > notes.id());
    let note = note_create(&notes, a.id, &a.key, &a.signer, 1, 72).await;
    let pair = |group| append_member(append_member(prefix.clone(), group), note.clone());
    let run = |raw: &[u8], phase: BatchPhase| run_batch(&platform, raw, phase);
    let legacy = signed_with(pair(legacy), &a.signer, &a.key).await;
    let (results, _) = run(&legacy.serialize_to_bytes().unwrap(), false.into());
    assert!(
        matches!(
            results.as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        ),
        "{results:?}"
    );
    let joined = sign(pair(decode(&split).transition), &a.signer, &a.key).await;
    let raw = RawStateTransition::split(&joined, None, &version).unwrap();
    let input = ExecutionInput::from_split_form(&decode(&raw), &version).unwrap();
    let StateTransition::Batch(content) = input.state_transition() else {
        panic!("expected a batch")
    };
    let mismatch = content.authorize_batch_shielded_bundle(BatchBundleToCheck {
        index: 1,
        actions: &[],
        flags: 0,
        value_balance: 0,
        anchor: &[0; 32],
        proof_len: 0,
        extra_sighash_data: &[],
    });
    assert!(matches!(
        mismatch,
        Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
    ));
    let witnesses = [raw.witness.unwrap()];
    let mut expected = None;
    for (phase, checks) in [
        (BatchPhase::PrepareProposal(&witnesses), 1),
        (BatchPhase::ProcessProposal(&witnesses), 1),
        (BatchPhase::ProcessProposalWithoutWitnesses, 0),
        (BatchPhase::FinalizeBlock(&witnesses), 0),
        (BatchPhase::FinalizeBlock(&[]), 0),
    ] {
        let outcome = run(&raw.transaction, phase);
        assert!(
            matches!(
                outcome.0.as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            ),
            "{:?}",
            outcome.0
        );
        assert_eq!(BUNDLE_CHECKS.get(), checks);
        assert_eq!(PUBLIC_INPUT_MEMBER.get(), Some(1));
        if let Some(control) = &expected {
            assert_eq!(control, &outcome);
        }
        expected = Some(outcome);
    }

    // A signature over a malformed bundle is valid, but the bundle is not.
    let mut bad = decode(&split).transition;
    let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(mint)) = token(&mut bad) else {
        panic!("expected mint")
    };
    mint.binding_signature[0] ^= 1;
    let bad = sign(pair(bad), &a.signer, &a.key).await;
    let raw = RawStateTransition::split(&bad, None, &version).unwrap();
    let (results, _) = run(
        &raw.transaction,
        BatchPhase::ProcessProposal(&[raw.witness.unwrap()]),
    );
    assert!(
        matches!(
            results.as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(_)]
        ),
        "{results:?}"
    );
    assert_eq!(BUNDLE_CHECKS.get(), 1);
    assert_eq!(PUBLIC_INPUT_MEMBER.get(), None);

    // A missing first contract refuses before the bundle verifier is reached.
    let missing = Identifier::from([90; 32]);
    let missing_token = Identifier::from(dpp::tokens::calculate_token_id(missing.as_bytes(), 0));
    let mut first = BatchTransition::new_token_transfer_transition(
        missing_token,
        a.id,
        missing,
        0,
        1,
        b.id,
        None,
        None,
        None,
        &a.key,
        2,
        0,
        &a.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap();
    let (
        StateTransition::Batch(BatchTransition::V1(batch)),
        StateTransition::Batch(BatchTransition::V1(group)),
    ) = (&mut first, decode(&split).transition)
    else {
        panic!("expected batches")
    };
    batch.transitions.extend(group.transitions);
    let raw =
        RawStateTransition::split(&sign(first, &a.signer, &a.key).await, None, &version).unwrap();
    let (results, _) = run(
        &raw.transaction,
        BatchPhase::PrepareProposal(&[raw.witness.unwrap()]),
    );
    assert!(
        matches!(
            results.as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(_)]
        ),
        "{results:?}"
    );
    assert_eq!(BUNDLE_CHECKS.get(), 0);
}

async fn batch_transfer(
    a: &Wallet,
    b: &Wallet,
    id: Identifier,
    contract: Identifier,
    nonce: u64,
    amount: u64,
) -> StateTransition {
    BatchTransition::new_token_transfer_transition(
        id,
        a.id,
        contract,
        0,
        amount,
        b.id,
        None,
        None,
        None,
        &a.key,
        nonce,
        0,
        &a.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap()
}

// A group's authorization binds the proposal, so the same bundle can follow
// different prefixes without reproving it. Use real outputs at both action limits.
fn group_mint_with_actions(
    a: &Wallet,
    id: Identifier,
    contract: Identifier,
    count: usize,
) -> [StateTransition; 2] {
    let mut rng = StdRng::seed_from_u64(491);
    // Coinbase is the outputs-only builder that does not pad a single action to two.
    let mut builder = Builder::<DashMemo>::new(BundleType::Coinbase, Anchor::empty_tree());
    for _ in 0..count {
        builder
            .add_output(None, spend_keys().2, NoteValue::from_raw(1), [0; 36])
            .unwrap();
    }
    let proved = builder
        .build::<i64>(&mut rng)
        .unwrap()
        .unwrap()
        .0
        .create_proof(get_proving_key(), &mut rng)
        .unwrap();
    let mut authorize = |hash| {
        bundle_params(
            &proved
                .clone()
                .apply_signatures(&mut rng, hash, &[])
                .unwrap(),
        )
        .0
    };
    let content = authorize([0; 32]);
    assert_eq!(content.actions.len(), count);
    let proposal = TokenMintToPoolTransition::V0(TokenMintToPoolTransitionV0 {
        base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
            token_id: id,
            data_contract_id: contract,
            identity_contract_nonce: 4,
            ..Default::default()
        }),
        amount: count as u64,
        actions: content.actions,
        anchor: content.anchor,
        proof: content.proof,
        ..Default::default()
    });
    let extra = token_pool_output_only_extra_sighash_data(
        TokenTransitionActionType::MintToPool,
        id.as_bytes(),
        a.id.as_bytes(),
        VERSION,
    )
    .unwrap();
    let legacy = compute_platform_sighash(&proved.commitment().into(), &extra);
    let split_id = proposal.calculate_split_action_id(a.id).unwrap();
    let split = split_group_bundle_sighash(
        &proposal.split_bundle_digest().unwrap(),
        split_id.as_bytes(),
        &hash_single(proposal.proof()),
    );
    // Each form binds its own digest even though the underlying proof is identical.
    [(legacy, None), (split, Some(split_id))].map(|(hash, split_id)| {
        let authorized = authorize(hash);
        let mut mint = proposal.clone();
        let TokenMintToPoolTransition::V0(inner) = &mut mint;
        inner.actions = authorized.actions;
        inner.binding_signature = authorized.binding_signature;
        let action_id =
            split_id.unwrap_or_else(|| inner.calculate_action_id(a.id, VERSION).unwrap());
        inner
            .base
            .set_using_group_info(Some(GroupStateTransitionInfo {
                group_contract_position: 0,
                action_id,
                action_is_proposer: true,
            }));
        BatchTransition::V1(BatchTransitionV1 {
            owner_id: a.id,
            transitions: vec![BatchedTransition::Token(TokenTransition::MintToPool(mint))],
            user_fee_increase: 0,
            signature_public_key_id: a.key.id(),
            signature: Default::default(),
        })
        .into()
    })
}

#[tokio::test]
async fn should_charge_a_split_form_refusal_before_the_bundles_item_its_compute_fee_once() {
    let initial = dash_to_credits!(2.0);
    let ([platform, _], a, b, id, contract) = pool_with_budget(true, Some(initial));
    let v = batch_version();
    let prefix = batch_transfer(&a, &b, id, contract, 2, 1).await;
    let invalid = batch_transfer(&a, &b, id, contract, 3, 100_001).await;
    for (count, compute) in [(1, 62_000_000), (16, 392_000_000)] {
        let mints = group_mint_with_actions(&a, id, contract, count);
        for index in [0, 1] {
            for increase in [0, 17] {
                let [legacy, st] = mints.clone().map(|mint| {
                    let mut st = append_member(invalid.clone(), mint);
                    if index == 1 {
                        st = append_member(prefix.clone(), st);
                    }
                    let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
                        panic!()
                    };
                    batch.user_fee_increase = increase;
                    st
                });
                let legacy = signed_with(legacy, &a.signer, &a.key).await;
                let legacy_hash = legacy_signed_bytes_hash_fee(&legacy);
                let legacy = legacy.serialize_to_bytes().unwrap();
                let (result, _) = run_batch(&platform, &legacy, false.into());
                let [PaidConsensusError {
                    actual_fees: base,
                    item_index: Some(i),
                    ..
                }] = result.as_slice()
                else {
                    panic!("{result:?}")
                };
                assert_eq!(*i, index);
                assert!(base.processing_fee < compute);
                assert_eq!(BUNDLE_CHECKS.get(), 0);
                let split = sign(st.clone(), &a.signer, &a.key).await;
                let raw = RawStateTransition::split(&split, None, &v).unwrap();
                let witnesses = [raw.witness.unwrap()];
                let declared_witness_bytes = if count == 1 { 5_191 } else { 40_246 };
                assert_eq!(witnesses[0].len() as u64, declared_witness_bytes);
                let expected_archive = archive_fee(
                    ArchiveBytes {
                        tx_bytes: raw.transaction.len() as u64,
                        declared_witness_bytes,
                    },
                    &v,
                )
                .unwrap();
                let mut control = None;
                for phase in [
                    BatchPhase::PrepareProposal(&witnesses),
                    BatchPhase::ProcessProposal(&witnesses),
                    BatchPhase::ProcessProposalWithoutWitnesses,
                    BatchPhase::FinalizeBlock(&[]),
                ] {
                    let tx = platform.drive.grove.start_transaction();
                    let state = state_at(&platform, v.protocol_version);
                    BUNDLE_CHECKS.set(0);
                    let result = platform
                        .process_raw_state_transitions(
                            phase.block(std::slice::from_ref(&raw.transaction)),
                            &state,
                            &BlockInfo::default(),
                            &tx,
                            &v,
                            phase.proposing(),
                            None,
                        )
                        .unwrap()
                        .into_execution_results();
                    let [PaidConsensusError {
                        actual_fees,
                        item_index: Some(i),
                        ..
                    }] = result.as_slice()
                    else {
                        panic!("{result:?}")
                    };
                    assert_eq!(*i, index);
                    assert_eq!(BUNDLE_CHECKS.get(), usize::from(phase.authorizes()));
                    // The legacy form signs the bundle and pays for hashing it. The
                    // split form signs its transaction, which holds the proof's hash.
                    let bid = |fee: u64| fee + fee * u64::from(increase) / 100;
                    let split_hash = signed_bytes_hash_fee(raw.transaction.len());
                    assert!(split_hash < legacy_hash);
                    assert_eq!(
                        actual_fees.processing_fee + bid(legacy_hash)
                            - bid(split_hash)
                            - base.processing_fee,
                        bid(compute)
                    );
                    assert_eq!(actual_fees.archive_fee, expected_archive);
                    let left = initial - actual_fees.checked_total_fee().unwrap();
                    assert_eq!(
                        platform
                            .drive
                            .fetch_identity_balance(a.id.to_buffer(), Some(&tx), &v)
                            .unwrap(),
                        Some(left)
                    );
                    assert_eq!(
                        platform
                            .drive
                            .fetch_identity_key_remaining_budget(
                                a.id.to_buffer(),
                                a.key.id(),
                                Some(&tx),
                                &v
                            )
                            .unwrap(),
                        Some(left)
                    );
                    let root = platform
                        .drive
                        .grove
                        .root_hash(Some(&tx), &v.drive.grove_version)
                        .unwrap()
                        .unwrap();
                    let outcome = (result, root);
                    if let Some(expected) = &control {
                        assert_eq!(expected, &outcome);
                    }
                    control = Some(outcome);
                }
            }
        }
    }
}

#[tokio::test]
async fn should_reserve_a_bundles_compute_before_verifying_it() {
    let ([platform, _], a, b, id, contract) = pool(true);
    let prefix = batch_transfer(&a, &b, id, contract, 2, 1).await;
    let (_, mut legacy) = group_mints(&a, id, contract, 3).await;
    let batch = signed_with(
        append_member(prefix.clone(), legacy.clone()),
        &a.signer,
        &a.key,
    )
    .await;
    let raw = batch.serialize_to_bytes().unwrap();
    let (control, _) = run_batch(&platform, &raw, false.into());
    assert_matches!(
        control.as_slice(),
        [StateTransitionExecutionResult::SuccessfulExecution { .. }]
    );
    // A bad binding signature would expose any attempt to verify before admission.
    let TokenTransition::MintToPool(TokenMintToPoolTransition::V0(inner)) = token(&mut legacy)
    else {
        panic!()
    };
    inner.binding_signature[0] ^= 1;
    let bad = signed_with(append_member(prefix, legacy), &a.signer, &a.key)
        .await
        .serialize_to_bytes()
        .unwrap();
    let (invalid, _) = run_batch(&platform, &bad, false.into());
    assert_matches!(
        invalid.as_slice(),
        [PaidConsensusError {
            item_index: Some(1),
            error: ConsensusError::StateError(StateError::InvalidShieldedProofError(_)),
            ..
        }]
    );
    let v = batch_version();
    let StateTransition::Batch(batch) = batch else {
        panic!()
    };
    let compute = batch.shielded_bundle_compute_fee(&v).unwrap();
    // Keep the first transfer affordable, then leave less than the bundle
    // compute available after the prefix has been metered.
    let opening = 500_000_000;
    let archive = archive_fee(ArchiveBytes::legacy(raw.len() as u64), &v).unwrap();
    let overrun = opening - archive - compute / 2;
    platform
        .drive
        .remove_from_identity_balance(
            a.id.to_buffer(),
            dash_to_credits!(2.0) - opening,
            &BlockInfo::default(),
            true,
            None,
            &v,
        )
        .unwrap();
    let (result, _) =
        with_batch_item_processing_overrun(overrun, || run_batch(&platform, &raw, false.into()));
    let [PaidConsensusError {
        actual_fees,
        item_index: Some(1),
        error: ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_)),
        ..
    }] = result.as_slice()
    else {
        panic!("{result:?}")
    };
    assert_eq!(actual_fees.archive_fee, archive);
    assert!((overrun..opening - archive).contains(&actual_fees.processing_fee));
    let (invalid, _) =
        with_batch_item_processing_overrun(overrun, || run_batch(&platform, &bad, false.into()));
    assert_eq!(result, invalid);
}

#[tokio::test]
async fn should_never_charge_the_bundles_compute_fee_twice() {
    let ([platform, _], a, b, id, contract) = pool(true);
    let (split, legacy) = group_mints(&a, id, contract, 2).await;
    let invalid = batch_transfer(&a, &b, id, contract, 3, 100_001).await;
    let signed = sign(
        append_member(decode(&split).transition, invalid.clone()),
        &a.signer,
        &a.key,
    )
    .await;
    let v = batch_version();
    let raw = RawStateTransition::split(&signed, None, &v).unwrap();
    let split_bytes = ArchiveBytes {
        tx_bytes: raw.transaction.len() as u64,
        declared_witness_bytes: raw.witness.as_ref().unwrap().len() as u64,
    };
    let complete = run_batch(
        &platform,
        &raw.transaction,
        BatchPhase::ProcessProposal(&[raw.witness.unwrap()]),
    );
    assert_eq!(
        complete,
        run_batch(&platform, &raw.transaction, BatchPhase::FinalizeBlock(&[]))
    );
    let [PaidConsensusError {
        item_index: Some(1),
        actual_fees,
        ..
    }] = complete.0.as_slice()
    else {
        panic!("{complete:?}")
    };
    let legacy = signed_with(append_member(legacy, invalid), &a.signer, &a.key).await;
    let legacy_hash = legacy_signed_bytes_hash_fee(&legacy);
    let legacy = legacy.serialize_to_bytes().unwrap();
    let (control, _) = run_batch(&platform, &legacy, false.into());
    let [PaidConsensusError {
        item_index: Some(1),
        actual_fees: legacy_fees,
        ..
    }] = control.as_slice()
    else {
        panic!("{control:?}")
    };
    // The wire forms differ only in how their transaction and witness bytes are priced, and
    // in the bytes the identity signature is checked over, whose hash each pays for: the
    // legacy form signs the bundle, the split form a transaction that holds its proof's hash.
    assert_eq!(
        legacy_fees.archive_fee,
        archive_fee(ArchiveBytes::legacy(legacy.len() as u64), &v).unwrap()
    );
    let mut expected = legacy_fees.clone();
    expected.archive_fee = archive_fee(split_bytes, &v).unwrap();
    expected.processing_fee = expected.processing_fee - legacy_hash
        + signed_bytes_hash_fee(split_bytes.tx_bytes as usize);
    assert_eq!(actual_fees, &expected);
    assert!((62_000_000..124_000_000).contains(&actual_fees.processing_fee));
}

#[tokio::test]
async fn should_charge_the_bundles_compute_fee_only_once_its_item_is_built() {
    // With a 100% bid the key covers either the compute increase or the
    // prefix overrun, but cannot cover both in the next refusal condition.
    let ([platform, _], a, b, id, contract) = pool_with_budget(true, Some(1_000_000_000));
    let (split, legacy) = group_mints(&a, id, contract, 3).await;
    let mut prefix = batch_transfer(&a, &b, id, contract, 2, 1).await;
    let StateTransition::Batch(BatchTransition::V1(batch)) = &mut prefix else {
        panic!()
    };
    batch.user_fee_increase = 100;
    let StateTransition::Batch(bundle) = &legacy else {
        panic!()
    };
    let compute = bundle
        .shielded_bundle_compute_fee(&batch_version())
        .unwrap();
    let legacy = signed_with(append_member(prefix.clone(), legacy), &a.signer, &a.key).await;
    let legacy_hash = legacy_signed_bytes_hash_fee(&legacy);
    let signed = sign(
        append_member(prefix, decode(&split).transition),
        &a.signer,
        &a.key,
    )
    .await;
    let raw = RawStateTransition::split(&signed, None, &batch_version()).unwrap();
    let refuse = |bytes: &[u8], phase| {
        let outcome =
            with_batch_item_processing_overrun(960_000_000, || run_batch(&platform, bytes, phase));
        let [PaidConsensusError {
            error: ConsensusError::StateError(StateError::IdentityPublicKeyBudgetExceededError(_)),
            actual_fees,
            item_index: Some(1),
            ..
        }] = outcome.0.as_slice()
        else {
            panic!("{outcome:?}")
        };
        (actual_fees.processing_fee, outcome)
    };
    let (base, _) = refuse(&legacy.serialize_to_bytes().unwrap(), false.into());
    assert_eq!(BUNDLE_CHECKS.get(), 0);
    let witnesses = [raw.witness.unwrap()];
    let complete = refuse(&raw.transaction, BatchPhase::ProcessProposal(&witnesses));
    assert_eq!(BUNDLE_CHECKS.get(), 1);
    // Each form pays for hashing what its identity signature covers, at the 100% bid too.
    let split_hash = signed_bytes_hash_fee(raw.transaction.len());
    assert_eq!(
        complete.0 + 2 * legacy_hash,
        base + 2 * compute + 2 * split_hash
    );
    assert_eq!(
        complete,
        refuse(&raw.transaction, BatchPhase::FinalizeBlock(&[]))
    );
    assert_eq!(BUNDLE_CHECKS.get(), 0);
}

mod check_tx;
