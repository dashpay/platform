//! End-to-end coverage of document action fees (the `actionFees` keyword, protocol version
//! 14): a document type charges a fixed fee in credits for an action, split between the
//! contract's owner pot and its moderators pot. Whoever pays the gas pays the fee: the signer,
//! or the contract owner when they sponsor the gas. The contract owner never pays into their
//! own owner pot, a transition that fails pays no fee, and the credits only ever move, so the
//! sum of all credits changes by the gas alone.
//!
//! On a contract that declares fee shares the owner pot belongs to the holders of the shares,
//! so there the contract owner pays the owner part in full, as the signer and as the gas
//! sponsor. A contract may declare fee shares from protocol version 16: those tests run under
//! the latest protocol version.

use super::gas_sponsorship::gas_sponsorship_tests::{
    balance_of, credits_in_trees_of, process_alone, process_batch_pair, signed_pair, total_fee,
    Sponsorship, GAS_SPONSOR_INSUFFICIENT_BALANCE, IDENTITY_INSUFFICIENT_BALANCE,
};
use super::*;

mod action_fee_tests {
    use super::*;
    use crate::execution::validation::state_transition::tests::setup_identity_without_adding_it;
    use dpp::identity::accessors::IdentitySettersV0;
    use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
    use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::{
        check_tx::check, version as batch_version,
    };
    use crate::test::helpers::state_mutation_guard::assert_check_tx_valid_at_all_levels;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::{
        InternalError, PaidConsensusError, SuccessfulExecution, UnpaidConsensusError,
    };
    use crate::execution::engine::order_rules::tests::order_and_run;
    use dpp::balances::credits::MAX_CREDITS;
    use dpp::dashcore::hashes::Hash;
    use dpp::dashcore::{BlockHash, ChainLock};
    use dpp::block::epoch::Epoch;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
    use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
    use dpp::state_transition::contract_fee_claim_transition::methods::ContractFeeClaimTransitionMethodsV0;
    use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
    use crate::platform_types::platform::PlatformRef;
    use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
    use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
    use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
    use dpp::state_transition::batch_transition::share_purchase_transition::{
        SharePurchaseTransition, SharePurchaseTransitionV0,
    };
    use dpp::state_transition::batch_transition::share_transfer_transition::{
        ShareTransferTransition, ShareTransferTransitionV0,
    };
    use dpp::data_contract::config::fee_shares::ContractFeeShareOffer;
    use drive::util::batch::drive_op_batch::ContractFeePotOperationType;
    use drive::util::batch::DriveOperation;
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    use drive::drive::contract::fee_pots::types::ContractFeeShareHolding;
    use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
    use dpp::data_contract::document_type::accessors::{
        DocumentTypeV0MutGetters, DocumentTypeV2Getters,
    };
    use dpp::data_contract::document_type::action_fees::agreement::{
        AgreedFeeMultiplier, DocumentActionFeeAgreement,
    };
    use dpp::data_contract::document_type::action_fees::{
        ActionFeePricing, ContractFeePot, DocumentActionFee,
    };
    use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
    use dpp::data_contract::document_type::{DocumentType, DocumentTypeRef};
    use dpp::data_contract::DataContract;
    use dpp::document::property_names::PRICE;
    use dpp::document::Document;
    use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey};
    use dpp::platform_value::{platform_value, Value};
    use dpp::state_transition::batch_transition::batched_transition::document_transition_action_type::DocumentTransitionActionType;
    use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
    use dpp::state_transition::StateTransition;
    use dpp::tests::json_document::json_document_to_contract;
    use dpp::tokens::calculate_token_id;
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use dpp::tokens::token_payment_info::TokenPaymentInfo;
    use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
    use drive::grovedb::Transaction;
    use drive::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
    use drive::util::batch::GroveDbOpBatch;
    use drive::util::storage_flags::StorageFlags;
    use simple_signer::signer::SimpleSigner;

    use crate::platform_types::platform_state::PlatformStateV0Methods;
    use dpp::serialization::PlatformSerializable;
    use std::sync::Arc;

    const IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED: u32 = 40218;

    /// What creating a card costs on top of the gas: 0.0001 Dash for the contract owner and
    /// 0.001 Dash for the moderation team.
    const OWNER_PART: Credits = 10_000_000;
    const MODERATORS_PART: Credits = 100_000_000;

    fn card_action_fees(pricing: &str) -> Value {
        platform_value!({
            "pricing": pricing,
            "create": {"owner": OWNER_PART, "moderators": MODERATORS_PART},
        })
    }

    /// Declares `action_fees` on the `document_type_name` document type, on a contract that
    /// keeps a banlist when `moderated`, and parses the document type again so that it carries
    /// them.
    fn declare_action_fees(
        contract: &mut DataContract,
        document_type_name: &str,
        action_fees: Value,
        moderated: bool,
        platform_version: &PlatformVersion,
    ) {
        if moderated {
            contract.set_config(contract.config().clone().with_moderation(Some(
                ContractModerationConfig {
                    banlist: true,
                    suspensions: false,
                    moderators: ContractModerators::ContractOwner,
                    warnings: false,
                },
            )));
        }
        let contract_id = contract.id();
        let config = contract.config().clone();
        let tokens = contract.tokens().clone();
        let document_type = contract
            .document_types_mut()
            .get_mut(document_type_name)
            .expect("expected the document type");
        let mut schema = document_type.schema().clone();
        schema
            .insert("actionFees".to_string(), action_fees)
            .expect("expected to declare the action fees");
        *document_type = DocumentType::try_from_schema(
            contract_id,
            1,
            config.version(),
            document_type_name,
            schema,
            None,
            &tokens,
            &config,
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the document type to parse with its action fees");
        assert!(document_type.action_fees().is_some());
    }

    /// The card game of the sponsorship tests, whose card creation also charges an action fee
    fn game(
        offered: GasFeesPaidBy,
        pricing: &'static str,
        owner_credits: Credits,
        user_credits: Credits,
        user_key_budget: Option<Credits>,
    ) -> Sponsorship {
        game_with_gold(
            offered,
            pricing,
            owner_credits,
            user_credits,
            15,
            user_key_budget,
        )
    }

    /// `game` with a user holding `user_gold` gold; a card costs 10
    fn game_with_gold(
        offered: GasFeesPaidBy,
        pricing: &'static str,
        owner_credits: Credits,
        user_credits: Credits,
        user_gold: u64,
        user_key_budget: Option<Credits>,
    ) -> Sponsorship {
        Sponsorship::build_customized(
            PlatformVersion::latest(),
            offered,
            false,
            owner_credits,
            user_credits,
            user_gold,
            user_key_budget,
            move |contract| {
                declare_action_fees(
                    contract,
                    "card",
                    card_action_fees(pricing),
                    true,
                    PlatformVersion::latest(),
                )
            },
        )
    }

    fn pots(setup: &Sponsorship, tx: &Transaction) -> (Credits, Credits) {
        pots_of(
            &setup.platform,
            setup.contract.id(),
            tx,
            setup.platform_version,
        )
    }

    /// Every credit held in a tree: identity balances, pools, and the fee pots among the
    /// prefunded balances.
    fn credits_in_trees(setup: &Sponsorship, tx: &Transaction) -> Credits {
        credits_in_trees_of(&setup.platform, tx, setup.platform_version)
    }

    fn unpaid_codes(result: &StateTransitionExecutionResult) -> Vec<u32> {
        match result {
            UnpaidConsensusError(error) => vec![error.code()],
            other => panic!("expected an unpaid rejection, got {other:?}"),
        }
    }

    /// The game with a platform that knows a chain lock, and a fee of so much for the owner of
    /// the contract, and so much for its moderators.
    fn game_to_order(
        offered: GasFeesPaidBy,
        owner_credits: Credits,
        user_key_budget: Option<Credits>,
        (owner, moderators): (Credits, Credits),
    ) -> Sponsorship {
        let fees = platform_value!({
            "pricing": "feeMultiplier",
            "create": { "owner": owner, "moderators": moderators },
        });
        let mut setup = Sponsorship::build_customized(
            PlatformVersion::latest(),
            offered,
            false,
            owner_credits,
            dash_to_credits!(1),
            1000,
            user_key_budget,
            |contract| {
                if owner > 0 {
                    declare_action_fees(contract, "card", fees, true, PlatformVersion::latest());
                }
            },
        );
        let lock = ChainLock {
            block_height: 1,
            block_hash: BlockHash::all_zeros(),
            signature: [0; 96].into(),
        };
        let core = &mut setup.platform.core_rpc;
        core.expect_get_best_chain_lock()
            .returning(move || Ok(lock.clone()));
        setup
    }

    /// Cards of one user, each with a nonce of its own.
    async fn cards(
        setup: &Sponsorship,
        paid_by: GasFeesPaidBy,
        user: &Identity,
        key: &IdentityPublicKey,
        signer: &SimpleSigner,
    ) -> Vec<Vec<u8>> {
        let multiplier = setup.fee_schedule_multiplier();
        let create = DocumentTransitionActionType::Create;
        let agreement = setup.card_action_fee_agreement(create, multiplier);
        let card = setup.contract.document_type_for_name("card").unwrap();
        let mut cards = Vec::new();
        for nonce in 1..=6 {
            let (mut document, entropy) = setup.card_of(user);
            document
                .set_id_for_creation(card, &entropy.0, nonce, setup.platform_version)
                .unwrap();
            let creation = BatchTransition::new_document_creation_transition_from_document(
                document,
                card,
                entropy.0,
                key,
                nonce,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(10),
                    gas_fees_paid_by: paid_by,
                })),
                signer,
                setup.platform_version,
                Some(StateTransitionCreationOptions {
                    action_fee_agreement: agreement,
                    ..Default::default()
                }),
            );
            cards.push(creation.await.unwrap().serialize_to_bytes().unwrap());
        }
        cards
    }

    async fn cards_of_the_user(setup: &Sponsorship, paid_by: GasFeesPaidBy) -> Vec<Vec<u8>> {
        let (key, signer) = (&setup.user_key, &setup.user_signer);
        cards(setup, paid_by, &setup.user, key, signer).await
    }

    #[tokio::test]
    async fn should_order_no_more_actions_than_their_signer_can_pay_the_fees_of() {
        let payer = GasFeesPaidBy::DocumentOwner;
        for (fee, expected) in [(dash_to_credits!(0.6), 1), (dash_to_credits!(0.3), 3)] {
            let setup = game_to_order(payer, dash_to_credits!(0.1), None, (fee, 1000));
            let cards = cards_of_the_user(&setup, payer).await;
            assert_eq!(order_and_run(&setup.platform, &cards, 0), (expected, 0));
        }
    }

    #[tokio::test]
    async fn should_order_no_more_actions_than_their_sponsor_can_pay_the_fees_of() {
        // The part of the owner is no cost of the sponsor, who is the owner.
        let fees = (dash_to_credits!(0.6), dash_to_credits!(0.3));
        let payer = GasFeesPaidBy::ContractOwner;
        let setup = game_to_order(payer, dash_to_credits!(1), None, fees);
        let cards = cards_of_the_user(&setup, payer).await;
        assert_eq!(order_and_run(&setup.platform, &cards, 0), (3, 0));
    }

    #[tokio::test]
    async fn should_let_the_signer_pay_when_its_sponsor_cannot() {
        let payer = GasFeesPaidBy::PreferContractOwner;
        let fees = (dash_to_credits!(0.3), 1000);
        let setup = game_to_order(payer, dash_to_credits!(0.0001), None, fees);
        let cards = cards_of_the_user(&setup, payer).await;
        assert_eq!(order_and_run(&setup.platform, &cards, 0), (3, 0));
    }

    #[tokio::test]
    async fn should_order_no_more_of_a_signer_than_its_key_may_spend() {
        let payer = GasFeesPaidBy::DocumentOwner;
        for (budget, expected) in [(None, 6), (Some(300_000_000), 1)] {
            let setup = game_to_order(payer, dash_to_credits!(0.1), budget, (0, 0));
            let cards = cards_of_the_user(&setup, payer).await;
            assert_eq!(order_and_run(&setup.platform, &cards, 0), (expected, 0));
        }
    }

    #[tokio::test]
    async fn should_order_nothing_signed_with_a_key_that_ends_before_the_block() {
        let payer = GasFeesPaidBy::DocumentOwner;
        let setup = game_to_order(payer, dash_to_credits!(0.1), None, (0, 0));
        let (mut user, signer, key) = setup_identity_without_adding_it(777, dash_to_credits!(1));
        user.add_public_key(key.clone().with_limits(None, Some(1000)));
        let (block, version) = (BlockInfo::default(), setup.platform_version);
        let drive = &setup.platform.drive;
        let added = drive.add_new_identity(user.clone(), false, &block, true, None, version);
        added.unwrap();
        let token = calculate_token_id(setup.contract.id().as_bytes(), 0);
        add_tokens_to_identity(&setup.platform, token.into(), user.id(), 1000);
        let cards = cards(&setup, payer, &user, &key, &signer).await;
        assert_eq!(order_and_run(&setup.platform, &cards, 999), (6, 0));
        assert_eq!(order_and_run(&setup.platform, &cards, 1000), (0, 0));
    }

    #[tokio::test]
    async fn should_charge_the_signer_the_gas_and_the_fee_and_fill_both_pots() {
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "fixed",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        let transition = setup.card_creation(GasFeesPaidBy::DocumentOwner).await;
        let tx = setup.platform.drive.grove.start_transaction();
        let credits_before = credits_in_trees(&setup, &tx);

        let result = setup.process(&transition, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        let gas = total_fee(&result);
        assert_eq!(
            setup.credits(&setup.user, &tx),
            dash_to_credits!(0.1) - gas - OWNER_PART - MODERATORS_PART
        );
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            dash_to_credits!(0.1),
            "the owner part waits in the owner pot until it is claimed"
        );
        assert_eq!(pots(&setup, &tx), (OWNER_PART, MODERATORS_PART));
        // The fee only moved, from a balance into the pots: what left the trees is the gas,
        // which reaches the fee pools at the end of the block, and the fee is no part of it.
        assert_eq!(credits_before - credits_in_trees(&setup, &tx), gas);
    }

    #[tokio::test]
    async fn should_scale_a_fee_priced_by_the_fee_multiplier_with_the_epoch_multiplier() {
        for (pricing, scaled) in [("feeMultiplier", true), ("fixed", false)] {
            let setup = game(
                GasFeesPaidBy::DocumentOwner,
                pricing,
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
                None,
            );
            let mut batch = GroveDbOpBatch::new();
            batch.push(
                Epoch::new(0)
                    .expect("expected epoch 0")
                    .update_fee_multiplier_operation(1_500),
            );
            setup
                .platform
                .drive
                .grove_apply_batch(batch, false, None, &setup.platform_version.drive)
                .expect("expected to set the multiplier of epoch 0");

            let transition = setup
                .card_creation_agreeing(
                    GasFeesPaidBy::DocumentOwner,
                    setup.card_action_fee_agreement(
                        DocumentTransitionActionType::Create,
                        AgreedFeeMultiplier {
                            known_permille: 1_500,
                            increase_tolerance_percent: 0,
                        },
                    ),
                )
                .await;
            // The mempool prices the fee as a block does: a fee priced by the multiplier must
            // reach the execution event with the multiplier read, on this route too.
            assert_eq!(setup.check_tx(&transition), Vec::<u32>::new(), "{pricing}");
            let tx = setup.platform.drive.grove.start_transaction();
            let result = setup.process(&transition, &tx);

            assert_matches!(result, SuccessfulExecution { .. });
            let expected = if scaled {
                (OWNER_PART * 3 / 2, MODERATORS_PART * 3 / 2)
            } else {
                (OWNER_PART, MODERATORS_PART)
            };
            assert_eq!(pots(&setup, &tx), expected, "pricing {pricing}");
        }
    }

    #[tokio::test]
    async fn should_not_charge_the_contract_owner_their_own_owner_part() {
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "fixed",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        // The contract owner holds no gold; give them some to pay for the card.
        add_tokens_to_identity_in(&setup, 15);
        let transition = setup
            .card_creation_by_the_contract_owner(GasFeesPaidBy::DocumentOwner)
            .await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        let gas = total_fee(&result);
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            dash_to_credits!(0.1) - gas - MODERATORS_PART
        );
        assert_eq!(pots(&setup, &tx), (0, MODERATORS_PART));
    }

    /// Gold for the contract owner, who holds none and pays for a card like anybody else
    fn add_tokens_to_identity_in(setup: &Sponsorship, amount: u64) {
        let token_id = calculate_token_id(setup.contract.id().as_bytes(), 0);
        add_tokens_to_identity(
            &setup.platform,
            token_id.into(),
            setup.contract_owner.id(),
            amount,
        );
    }

    #[tokio::test]
    async fn should_charge_a_paying_sponsor_the_fee_too_and_let_an_unfunded_user_act() {
        let setup = game(
            GasFeesPaidBy::ContractOwner,
            "fixed",
            dash_to_credits!(0.1),
            0,
            None,
        );
        let transition = setup.card_creation(GasFeesPaidBy::ContractOwner).await;
        assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        let gas = total_fee(&result);
        assert_eq!(setup.credits(&setup.user, &tx), 0);
        // The sponsor is the contract owner: they pay the gas and the moderators part, and
        // nothing into their own owner pot.
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            dash_to_credits!(0.1) - gas - MODERATORS_PART
        );
        assert_eq!(pots(&setup, &tx), (0, MODERATORS_PART));
    }

    /// The latest protocol version, which selects fee shares.
    fn fee_shares_version() -> &'static PlatformVersion {
        PlatformVersion::latest()
    }

    /// Who holds the other share of the game with fee shares: an identity that is not the
    /// contract owner.
    const PARTNER: Identifier = Identifier::new([0x77; 32]);

    /// `game` under the version that selects fee shares. With `fee_shares` the contract
    /// declares two shares, one the contract owner's and one a partner's, so half of its
    /// owner pot belongs to somebody else. Without, it is the same game with an owner pot
    /// that is all the owner's.
    fn game_at_the_fee_shares_version(
        offered: GasFeesPaidBy,
        fee_shares: bool,
        owner_credits: Credits,
        user_credits: Credits,
    ) -> Sponsorship {
        game_charging_at_the_fee_shares_version(
            offered,
            fee_shares,
            owner_credits,
            user_credits,
            card_action_fees("fixed"),
        )
    }

    /// [`game_at_the_fee_shares_version`] whose card creation charges `action_fees`.
    fn game_charging_at_the_fee_shares_version(
        offered: GasFeesPaidBy,
        fee_shares: bool,
        owner_credits: Credits,
        user_credits: Credits,
        action_fees: Value,
    ) -> Sponsorship {
        Sponsorship::build_customized(
            fee_shares_version(),
            offered,
            false,
            owner_credits,
            user_credits,
            15,
            None,
            move |contract| {
                if fee_shares {
                    let declaration = ContractFeeShares::V0(ContractFeeSharesV0 {
                        total: 2,
                        locked_until: None,
                        allocations: vec![
                            ContractFeeShareAllocation {
                                identity: contract.owner_id(),
                                shares: 1,
                                release: None,
                            },
                            ContractFeeShareAllocation {
                                identity: PARTNER,
                                shares: 1,
                                release: None,
                            },
                        ],
                    });
                    contract
                        .set_config(contract.config().clone().with_fee_shares(Some(declaration)));
                }
                declare_action_fees(
                    contract,
                    "card",
                    action_fees.clone(),
                    true,
                    fee_shares_version(),
                )
            },
        )
    }

    /// On a contract with fee shares the contract owner who signs pays the owner part in
    /// full, like anyone else: part of the owner pot belongs to the other holders. Without
    /// fee shares, under the same version, the owner still pays no owner part.
    #[tokio::test]
    async fn should_charge_a_signing_contract_owner_the_owner_part_only_with_fee_shares() {
        for fee_shares in [true, false] {
            let setup = game_at_the_fee_shares_version(
                GasFeesPaidBy::DocumentOwner,
                fee_shares,
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
            );
            // The contract owner holds no gold; give them some to pay for the card.
            add_tokens_to_identity_in(&setup, 15);
            let transition = setup
                .card_creation_by_the_contract_owner(GasFeesPaidBy::DocumentOwner)
                .await;
            assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
            let tx = setup.platform.drive.grove.start_transaction();
            let credits_before = credits_in_trees(&setup, &tx);

            let result = setup.process(&transition, &tx);

            assert_matches!(result, SuccessfulExecution { .. });
            let gas = total_fee(&result);
            let owner_part = if fee_shares { OWNER_PART } else { 0 };
            assert_eq!(
                setup.credits(&setup.contract_owner, &tx),
                dash_to_credits!(0.1) - gas - owner_part - MODERATORS_PART,
                "fee shares: {fee_shares}"
            );
            assert_eq!(
                pots(&setup, &tx),
                (owner_part, MODERATORS_PART),
                "fee shares: {fee_shares}"
            );
            // The fee only moved, from a balance into the pots.
            assert_eq!(credits_before - credits_in_trees(&setup, &tx), gas);
        }
    }

    /// A paid document action and a transfer of fee shares of the same contract in one batch.
    /// Each item is executed against what the one before it left, so the order decides who
    /// earns the action fee: after the creation the transfer settles the sender at an index
    /// that counts the fee, and it stays the sender's; before the creation the share has
    /// moved already, and the fee is its new holder's. Either way the pot, the holdings and
    /// the balances are each written by both items, and no credits are made or lost.
    #[tokio::test]
    async fn should_let_a_transfer_see_the_action_fee_another_item_of_its_batch_paid() {
        let multi_item_version = fee_shares_version();

        for transfer_first in [false, true] {
            let setup = game_at_the_fee_shares_version(
                GasFeesPaidBy::DocumentOwner,
                true,
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
            );
            add_tokens_to_identity_in(&setup, 15);
            // The creation takes the owner's nonce 2 for the contract
            let creation = setup
                .card_creation_by_the_contract_owner(GasFeesPaidBy::DocumentOwner)
                .await;
            let transfer: StateTransition = BatchTransition::V1(BatchTransitionV1 {
                owner_id: setup.contract_owner.id(),
                transitions: vec![BatchedTransition::Share(ShareTransition::Transfer(
                    ShareTransferTransition::V0(ShareTransferTransitionV0 {
                        base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                            identity_contract_nonce: if transfer_first { 1 } else { 3 },
                            data_contract_id: setup.contract.id(),
                        }),
                        recipient_id: setup.user.id(),
                        shares: 1,
                    }),
                ))],
                user_fee_increase: 0,
                signature_public_key_id: setup.contract_owner_key.id(),
                signature: Default::default(),
            })
            .into();
            let (first, second) = if transfer_first {
                (transfer, creation)
            } else {
                (creation, transfer)
            };
            let batch = signed_pair(
                first,
                second,
                &setup.contract_owner_signer,
                &setup.contract_owner_key,
            )
            .await;
            let raw = batch.serialize_to_bytes().expect("expected to serialize");
            let state = setup.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &setup.platform.drive,
                state: &state,
                config: &setup.platform.config,
                core_rpc: &setup.platform.core_rpc,
            };
            let admission = setup
                .platform
                .check_tx(&raw, FirstTimeCheck, &platform_ref, multi_item_version)
                .expect("expected to check the transaction");
            assert!(
                admission.errors.is_empty(),
                "transfer first: {transfer_first}: {:?}",
                admission.errors
            );
            let tx = setup.platform.drive.grove.start_transaction();
            let credits_before = credits_in_trees(&setup, &tx);
            let holding_of = |identity: Identifier| {
                setup
                    .platform
                    .drive
                    .fetch_contract_fee_share_holding(
                        setup.contract.id(),
                        identity,
                        Some(&tx),
                        setup.platform_version,
                    )
                    .expect("expected to fetch the holding")
            };
            assert_eq!(
                holding_of(setup.contract_owner.id()),
                Some(ContractFeeShareHolding {
                    shares: 1,
                    settled_index: 0,
                    unclaimed: 0
                })
            );

            let result = setup
                .platform
                .platform
                .process_raw_state_transitions(
                    &[raw],
                    &state,
                    &BlockInfo::default(),
                    &tx,
                    multi_item_version,
                    false,
                    None,
                )
                .expect("expected to process the batch")
                .into_execution_results()
                .remove(0);

            assert_matches!(result, SuccessfulExecution { .. });
            let gas = total_fee(&result);
            // The contract owner paid both parts of the fee, as a holder among others does.
            assert_eq!(pots(&setup, &tx), (OWNER_PART, MODERATORS_PART));
            assert_eq!(
                setup.credits(&setup.contract_owner, &tx),
                dash_to_credits!(0.1) - gas - OWNER_PART - MODERATORS_PART,
                "transfer first: {transfer_first}"
            );
            assert_eq!(credits_before - credits_in_trees(&setup, &tx), gas);
            // Two shares: half of the owner part for each.
            let per_share = OWNER_PART / 2;
            let index = u128::from(per_share);
            let (sender, recipient) = if transfer_first {
                // The share moved at index 0 and the sender, with nothing earned, is gone:
                // the fee that arrived afterwards is the recipient's.
                (
                    None,
                    ContractFeeShareHolding {
                        shares: 1,
                        settled_index: 0,
                        unclaimed: 0,
                    },
                )
            } else {
                // The fee arrived first: the sender keeps it, without a share.
                (
                    Some(ContractFeeShareHolding {
                        shares: 0,
                        settled_index: index,
                        unclaimed: per_share,
                    }),
                    ContractFeeShareHolding {
                        shares: 1,
                        settled_index: index,
                        unclaimed: 0,
                    },
                )
            };
            assert_eq!(
                holding_of(setup.contract_owner.id()),
                sender,
                "transfer first: {transfer_first}"
            );
            assert_eq!(
                holding_of(setup.user.id()),
                Some(recipient),
                "transfer first: {transfer_first}"
            );
            assert_eq!(
                recipient.owed_at(index).expect("owed"),
                if transfer_first { per_share } else { 0 }
            );
        }
    }

    /// A purchase of fee shares beside a document action whose gas the seller sponsors, in one
    /// batch, in both orders. The seller's balance is written three times over the batch: it
    /// pays the action fee of the creation into the pots, it is paid the price of its share,
    /// and it pays the gas of the creation when the batch settles. The buyer's is written by
    /// the price and by its own gas. Each write lands, and no credits are made or lost.
    #[tokio::test]
    async fn should_pay_a_seller_that_also_sponsors_the_gas_of_another_item_of_the_batch() {
        const PRICE: Credits = 7_000_000;
        let multi_item_version = fee_shares_version();

        for purchase_first in [false, true] {
            let setup = game_at_the_fee_shares_version(
                GasFeesPaidBy::ContractOwner,
                true,
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
            );
            // The contract owner offers its one share. No transition has written an offer in
            // this harness, so it is written past the rules.
            setup
                .platform
                .drive
                .apply_drive_operations(
                    vec![DriveOperation::ContractFeePotOperation(
                        ContractFeePotOperationType::SetFeeShareOffer {
                            contract_id: setup.contract.id(),
                            seller_id: setup.contract_owner.id(),
                            offer: ContractFeeShareOffer {
                                shares: 1,
                                price_per_share: PRICE,
                            },
                        },
                    )],
                    true,
                    &BlockInfo::default(),
                    None,
                    setup.platform_version,
                )
                .expect("expected to write the offer");
            // The creation takes the user's nonce 2 for the contract
            let creation = setup.card_creation(GasFeesPaidBy::ContractOwner).await;
            let purchase: StateTransition = BatchTransition::V1(BatchTransitionV1 {
                owner_id: setup.user.id(),
                transitions: vec![BatchedTransition::Share(ShareTransition::Purchase(
                    SharePurchaseTransition::V0(SharePurchaseTransitionV0 {
                        base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                            identity_contract_nonce: if purchase_first { 1 } else { 3 },
                            data_contract_id: setup.contract.id(),
                        }),
                        seller_id: setup.contract_owner.id(),
                        shares: 1,
                        // More than the price: the price is what is charged
                        total_agreed_price: PRICE + 1_000_000,
                    }),
                ))],
                user_fee_increase: 0,
                signature_public_key_id: setup.user_key.id(),
                signature: Default::default(),
            })
            .into();
            let (first, second) = if purchase_first {
                (purchase, creation)
            } else {
                (creation, purchase)
            };
            let batch = signed_pair(first, second, &setup.user_signer, &setup.user_key).await;
            let raw = batch.serialize_to_bytes().expect("expected to serialize");
            let state = setup.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &setup.platform.drive,
                state: &state,
                config: &setup.platform.config,
                core_rpc: &setup.platform.core_rpc,
            };
            let admission = setup
                .platform
                .check_tx(&raw, FirstTimeCheck, &platform_ref, multi_item_version)
                .expect("expected to check the transaction");
            assert!(
                admission.errors.is_empty(),
                "purchase first: {purchase_first}: {:?}",
                admission.errors
            );
            let tx = setup.platform.drive.grove.start_transaction();
            let credits_before = credits_in_trees(&setup, &tx);

            let result = setup
                .platform
                .platform
                .process_raw_state_transitions(
                    &[raw],
                    &state,
                    &BlockInfo::default(),
                    &tx,
                    multi_item_version,
                    false,
                    None,
                )
                .expect("expected to process the batch")
                .into_execution_results()
                .remove(0);

            assert_matches!(result, SuccessfulExecution { .. });
            // The sponsor paid both parts of the creation's fee, as on a contract with fee
            // shares it does.
            assert_eq!(pots(&setup, &tx), (OWNER_PART, MODERATORS_PART));
            let seller_after = setup.credits(&setup.contract_owner, &tx);
            let buyer_after = setup.credits(&setup.user, &tx);
            // What left the trees is the gas alone, whoever paid which part of it.
            let gas = credits_before - credits_in_trees(&setup, &tx);
            assert!(gas > 0);
            assert_eq!(
                seller_after + buyer_after + OWNER_PART + MODERATORS_PART + gas,
                2 * dash_to_credits!(0.1),
                "purchase first: {purchase_first}"
            );
            // The seller got the price on top of what it paid as the sponsor, and the buyer
            // paid the price and the gas of its own item, never the action fee.
            let seller_gas =
                dash_to_credits!(0.1) + PRICE - OWNER_PART - MODERATORS_PART - seller_after;
            let buyer_gas = dash_to_credits!(0.1) - PRICE - buyer_after;
            assert_eq!(seller_gas + buyer_gas, gas);
            assert!(
                seller_gas > 0 && seller_gas < gas,
                "the seller paid {seller_gas} of {gas} as the sponsor of the creation"
            );
            assert!(
                buyer_gas > 0 && buyer_gas < gas,
                "the buyer paid {buyer_gas} of {gas} for its purchase"
            );

            let holding_of = |identity: Identifier| {
                setup
                    .platform
                    .drive
                    .fetch_contract_fee_share_holding(
                        setup.contract.id(),
                        identity,
                        Some(&tx),
                        setup.platform_version,
                    )
                    .expect("expected to fetch the holding")
            };
            // Two shares: half of the owner part for each.
            let per_share = OWNER_PART / 2;
            let index = u128::from(per_share);
            let (seller, buyer) = if purchase_first {
                // The share was sold at index 0 and the seller, with nothing earned, is gone:
                // the fee that arrived afterwards is the buyer's.
                (
                    None,
                    ContractFeeShareHolding {
                        shares: 1,
                        settled_index: 0,
                        unclaimed: 0,
                    },
                )
            } else {
                // The fee arrived first: the seller keeps it, without a share.
                (
                    Some(ContractFeeShareHolding {
                        shares: 0,
                        settled_index: index,
                        unclaimed: per_share,
                    }),
                    ContractFeeShareHolding {
                        shares: 1,
                        settled_index: index,
                        unclaimed: 0,
                    },
                )
            };
            assert_eq!(
                holding_of(setup.contract_owner.id()),
                seller,
                "purchase first: {purchase_first}"
            );
            assert_eq!(
                holding_of(setup.user.id()),
                Some(buyer),
                "purchase first: {purchase_first}"
            );
            // The offer went with its one share.
            assert_eq!(
                setup
                    .platform
                    .drive
                    .fetch_contract_fee_share_offer(
                        setup.contract.id(),
                        setup.contract_owner.id(),
                        Some(&tx),
                        setup.platform_version,
                    )
                    .expect("expected to fetch the offer"),
                None
            );
        }
    }

    /// The same for the contract owner who sponsors the gas of a user's action: with fee
    /// shares the sponsor pays the gas and both parts, without them the gas and the
    /// moderators part.
    #[tokio::test]
    async fn should_charge_a_sponsoring_contract_owner_the_owner_part_only_with_fee_shares() {
        for fee_shares in [true, false] {
            let setup = game_at_the_fee_shares_version(
                GasFeesPaidBy::ContractOwner,
                fee_shares,
                dash_to_credits!(0.1),
                0,
            );
            let transition = setup.card_creation(GasFeesPaidBy::ContractOwner).await;
            assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
            let tx = setup.platform.drive.grove.start_transaction();
            let credits_before = credits_in_trees(&setup, &tx);

            let result = setup.process(&transition, &tx);

            assert_matches!(result, SuccessfulExecution { .. });
            let gas = total_fee(&result);
            let owner_part = if fee_shares { OWNER_PART } else { 0 };
            assert_eq!(setup.credits(&setup.user, &tx), 0);
            assert_eq!(
                setup.credits(&setup.contract_owner, &tx),
                dash_to_credits!(0.1) - gas - owner_part - MODERATORS_PART,
                "fee shares: {fee_shares}"
            );
            assert_eq!(
                pots(&setup, &tx),
                (owner_part, MODERATORS_PART),
                "fee shares: {fee_shares}"
            );
            assert_eq!(credits_before - credits_in_trees(&setup, &tx), gas);
        }
    }

    /// What an insisted sponsor without credits is told its balance has to cover
    async fn required_of_an_unfunded_sponsor(fee_shares: bool) -> Credits {
        let setup = game_at_the_fee_shares_version(
            GasFeesPaidBy::ContractOwner,
            fee_shares,
            0,
            dash_to_credits!(0.1),
        );
        let transition = setup.card_creation(GasFeesPaidBy::ContractOwner).await;
        let tx = setup.platform.drive.grove.start_transaction();
        match setup.process(&transition, &tx) {
            UnpaidConsensusError(ConsensusError::StateError(
                StateError::GasSponsorInsufficientBalanceError(error),
            )) => error.required_balance(),
            other => panic!("expected the sponsor to be refused, got {other:?}"),
        }
    }

    /// Fee validation requires of a sponsor what execution charges: on a contract with fee
    /// shares the sponsor's balance has to cover the owner part too. A contract owner with
    /// what a sponsor needs without fee shares sponsors there, and is refused, unpaid, on the
    /// contract with them, by check tx and by a block.
    #[tokio::test]
    async fn should_require_a_sponsor_to_cover_the_owner_part_only_with_fee_shares() {
        let required_without = required_of_an_unfunded_sponsor(false).await;
        let required_with = required_of_an_unfunded_sponsor(true).await;
        assert!(
            required_with >= required_without + OWNER_PART,
            "with fee shares a sponsor needs {required_with}, without {required_without}"
        );
        // The gas of the extra pot write is far below the owner part itself.
        assert!(required_with < required_without + 2 * OWNER_PART);
        // What is required moves by a few credits with the sponsor's own balance (the write
        // of a balance is estimated by its size), far less than the owner part.
        let sponsor_credits = required_without + 1_000;
        assert!(sponsor_credits < required_with);

        for fee_shares in [true, false] {
            let setup = game_at_the_fee_shares_version(
                GasFeesPaidBy::ContractOwner,
                fee_shares,
                sponsor_credits,
                dash_to_credits!(0.1),
            );
            let transition = setup.card_creation(GasFeesPaidBy::ContractOwner).await;
            let tx = setup.platform.drive.grove.start_transaction();

            if fee_shares {
                assert_eq!(
                    setup.check_tx(&transition),
                    vec![GAS_SPONSOR_INSUFFICIENT_BALANCE]
                );
                let result = setup.process(&transition, &tx);
                assert_eq!(
                    unpaid_codes(&result),
                    vec![GAS_SPONSOR_INSUFFICIENT_BALANCE]
                );
                assert_eq!(pots(&setup, &tx), (0, 0));
                assert_eq!(setup.credits(&setup.contract_owner, &tx), sponsor_credits);
            } else {
                // Check tx reserves more gas than a block estimates, so a balance this tight
                // is judged by the block alone.
                let result = setup.process(&transition, &tx);
                assert_matches!(result, SuccessfulExecution { .. });
                assert_eq!(pots(&setup, &tx), (0, MODERATORS_PART));
                assert_eq!(
                    setup.credits(&setup.contract_owner, &tx),
                    sponsor_credits - total_fee(&result) - MODERATORS_PART
                );
            }
            assert_eq!(setup.credits(&setup.user, &tx), dash_to_credits!(0.1));
        }
    }

    /// The most credits a fee can be declared at, which is more than a balance or a pot can
    /// hold, as one part of a card creation's fee.
    fn largest_action_fees(part: &str) -> Value {
        let (owner, moderators) = match part {
            "owner" => (MAX_CREDITS, 0),
            _ => (0, MAX_CREDITS),
        };
        platform_value!({
            "pricing": "fixed",
            "create": {"owner": owner, "moderators": moderators},
        })
    }

    /// Runs a card creation that asks `requested` of a sponsor owing a part of the largest
    /// fee, which nobody holds and no pot takes. Whether the sponsor holds the action fees is
    /// settled before the writes that would charge them are estimated, so the answer is the
    /// consensus refusal `code`, unpaid, from check tx, first and on recheck, and from a
    /// block, with nothing written: before, it was an internal error out of Drive's estimate
    /// of the pot write. Returns what the refusal says the payer's balance has to cover.
    async fn refused_for_the_largest_fee(
        setup: Sponsorship,
        requested: GasFeesPaidBy,
        code: u32,
    ) -> Credits {
        let transition = setup.card_creation(requested).await;
        assert_eq!(setup.check_tx(&transition), vec![code]);
        assert_eq!(setup.check_tx_at(&transition, Recheck), vec![code]);
        let tx = setup.platform.drive.grove.start_transaction();
        let root_before = root_hash(&setup, &tx);
        let owner_before = setup.credits(&setup.contract_owner, &tx);
        let user_before = setup.credits(&setup.user, &tx);

        let result = setup.process(&transition, &tx);

        assert_eq!(unpaid_codes(&result), vec![code]);
        assert_eq!(root_hash(&setup, &tx), root_before, "nothing is written");
        assert_eq!(pots(&setup, &tx), (0, 0));
        assert_eq!(setup.credits(&setup.contract_owner, &tx), owner_before);
        assert_eq!(setup.credits(&setup.user, &tx), user_before);
        match result {
            UnpaidConsensusError(ConsensusError::StateError(
                StateError::GasSponsorInsufficientBalanceError(error),
            )) => {
                assert_eq!(error.balance(), owner_before);
                error.required_balance()
            }
            UnpaidConsensusError(ConsensusError::StateError(
                StateError::IdentityInsufficientBalanceError(error),
            )) => {
                assert_eq!(error.balance(), user_before);
                error.required_balance()
            }
            other => panic!("expected a balance refusal, got {other:?}"),
        }
    }

    /// On a contract with fee shares the sponsor owes the owner part. Declared at the most
    /// credits there are, an insisted sponsor is refused for its balance, and is told the fee
    /// and the gas of the batch, as it is for any fee it does not hold.
    #[tokio::test]
    async fn should_refuse_an_insisted_sponsor_that_owes_the_largest_owner_part() {
        for (owner_credits, user_credits) in [
            (dash_to_credits!(0.1), dash_to_credits!(0.1)),
            // Neither holds anything.
            (0, 0),
        ] {
            let setup = game_charging_at_the_fee_shares_version(
                GasFeesPaidBy::ContractOwner,
                true,
                owner_credits,
                user_credits,
                largest_action_fees("owner"),
            );
            let required = refused_for_the_largest_fee(
                setup,
                GasFeesPaidBy::ContractOwner,
                GAS_SPONSOR_INSUFFICIENT_BALANCE,
            )
            .await;
            assert!(
                required > MAX_CREDITS,
                "the sponsor is told the fee and the gas: {required}"
            );
        }
    }

    /// A preferred sponsor that does not hold the largest owner part is passed over, without
    /// an estimate of what it would pay, and the signer, who owes the same part, is refused
    /// for its own balance.
    #[tokio::test]
    async fn should_pass_over_a_preferred_sponsor_that_owes_the_largest_owner_part() {
        let setup = game_charging_at_the_fee_shares_version(
            GasFeesPaidBy::PreferContractOwner,
            true,
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            largest_action_fees("owner"),
        );
        let required = refused_for_the_largest_fee(
            setup,
            GasFeesPaidBy::PreferContractOwner,
            IDENTITY_INSUFFICIENT_BALANCE,
        )
        .await;
        assert_eq!(required, MAX_CREDITS, "the signer is told the fee it owes");
    }

    /// Without fee shares the contract owner owes no owner part, so the same card creation is
    /// sponsored, under the same version: the largest owner part is waived, as before.
    #[tokio::test]
    async fn should_sponsor_a_creation_whose_largest_owner_part_is_waived_without_fee_shares() {
        for requested in [
            GasFeesPaidBy::ContractOwner,
            GasFeesPaidBy::PreferContractOwner,
        ] {
            let setup = game_charging_at_the_fee_shares_version(
                requested,
                false,
                dash_to_credits!(0.1),
                0,
                largest_action_fees("owner"),
            );
            let transition = setup.card_creation(requested).await;
            assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
            let tx = setup.platform.drive.grove.start_transaction();

            let result = setup.process(&transition, &tx);

            assert_matches!(result, SuccessfulExecution { .. });
            assert_eq!(pots(&setup, &tx), (0, 0));
            assert_eq!(
                setup.credits(&setup.contract_owner, &tx),
                dash_to_credits!(0.1) - total_fee(&result)
            );
        }
    }

    /// The moderators part is owed by a sponsor on every contract, so the largest one reached
    /// the same internal error before fee shares. At protocol version 16 it is a refusal for
    /// the sponsor's balance when the sponsor is insisted on, and for the signer's when it is
    /// only preferred.
    #[tokio::test]
    async fn should_refuse_for_a_balance_when_a_sponsor_owes_the_largest_moderators_part() {
        for (requested, code) in [
            (
                GasFeesPaidBy::ContractOwner,
                GAS_SPONSOR_INSUFFICIENT_BALANCE,
            ),
            (
                GasFeesPaidBy::PreferContractOwner,
                IDENTITY_INSUFFICIENT_BALANCE,
            ),
        ] {
            let setup = Sponsorship::build_customized(
                PlatformVersion::latest(),
                requested,
                false,
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
                15,
                None,
                move |contract| {
                    declare_action_fees(
                        contract,
                        "card",
                        largest_action_fees("moderators"),
                        true,
                        PlatformVersion::latest(),
                    )
                },
            );
            let required = refused_for_the_largest_fee(setup, requested, code).await;
            assert!(required >= MAX_CREDITS, "{required}");
        }
    }

    /// A sponsor that holds the action fees it owes is judged as before, on the gas and the
    /// fees together, and one that holds less than the fees is told the same amount: the fee
    /// writes are estimated as they are while the pots have room for them. Across sponsors
    /// and signers holding nothing, a little, just short of the fee, the fee and more, with
    /// and without fee shares, every amount named was compared with the one named before the
    /// sponsor was judged first, and none differs.
    #[tokio::test]
    async fn should_tell_a_sponsor_the_same_amount_whether_or_not_it_holds_the_fees() {
        let mut told = vec![];
        for owner_credits in [0, MODERATORS_PART - 1, MODERATORS_PART, MODERATORS_PART + 1] {
            let setup = game(
                GasFeesPaidBy::ContractOwner,
                "fixed",
                owner_credits,
                dash_to_credits!(0.1),
                None,
            );
            let transition = setup.card_creation(GasFeesPaidBy::ContractOwner).await;
            let tx = setup.platform.drive.grove.start_transaction();
            let UnpaidConsensusError(ConsensusError::StateError(
                StateError::GasSponsorInsufficientBalanceError(error),
            )) = setup.process(&transition, &tx)
            else {
                panic!("expected the sponsor to be refused");
            };
            assert_eq!(error.balance(), owner_credits);
            told.push(error.required_balance());
        }
        // Below the fee, at it and above it: what is told moves with the size of the number
        // the sponsor's balance would be left at, by a few credits and no more.
        let (least, most) = (
            *told.iter().min().expect("four answers"),
            *told.iter().max().expect("four answers"),
        );
        assert!(least > MODERATORS_PART, "{told:?}");
        assert!(most - least < 1_000, "{told:?}");
        // A balance just short of the fee and one just above it are told the same.
        assert_eq!(told[1], told[3], "{told:?}");
    }

    /// What the contract owner paid into the pot is the holders': the owner claims back its
    /// own share of it, half, and the other half stays in the pot for the partner.
    #[tokio::test]
    async fn should_pay_a_contract_owner_back_only_its_share_of_the_owner_part_it_paid() {
        let setup = game_at_the_fee_shares_version(
            GasFeesPaidBy::DocumentOwner,
            true,
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
        );
        add_tokens_to_identity_in(&setup, 15);
        let creation = setup
            .card_creation_by_the_contract_owner(GasFeesPaidBy::DocumentOwner)
            .await;
        let tx = setup.platform.drive.grove.start_transaction();
        assert_matches!(setup.process(&creation, &tx), SuccessfulExecution { .. });
        assert_eq!(pots(&setup, &tx), (OWNER_PART, MODERATORS_PART));
        let balance_before = setup.credits(&setup.contract_owner, &tx);

        let nonce = setup
            .platform
            .drive
            .fetch_identity_contract_nonce(
                setup.contract_owner.id().to_buffer(),
                setup.contract.id().to_buffer(),
                true,
                Some(&tx),
                setup.platform_version,
            )
            .expect("expected to fetch the contract nonce")
            .expect("expected the nonce the creation left");
        let claim = ContractFeeClaimTransition::try_from_identity_with_signer(
            &setup.contract_owner,
            &setup.contract_owner_key.id(),
            setup.contract.id(),
            ContractFeePot::Owner,
            (nonce & IDENTITY_NONCE_VALUE_FILTER) + 1,
            0,
            &setup.contract_owner_signer,
            setup.platform_version,
            None,
        )
        .await
        .expect("expected to build the claim");
        let result = setup.process(&claim, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            balance_before - total_fee(&result) + OWNER_PART / 2
        );
        assert_eq!(pots(&setup, &tx), (OWNER_PART / 2, MODERATORS_PART));
    }

    #[tokio::test]
    async fn should_refuse_unpaid_when_an_insisted_sponsor_covers_the_gas_but_not_the_fee() {
        // Half the moderators part: plenty for the gas, not for the gas and the fee.
        let setup = game(
            GasFeesPaidBy::ContractOwner,
            "fixed",
            MODERATORS_PART / 2,
            dash_to_credits!(0.1),
            None,
        );
        let transition = setup.card_creation(GasFeesPaidBy::ContractOwner).await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_eq!(
            unpaid_codes(&result),
            vec![GAS_SPONSOR_INSUFFICIENT_BALANCE]
        );
        assert_eq!(pots(&setup, &tx), (0, 0));
        assert_eq!(setup.credits(&setup.user, &tx), dash_to_credits!(0.1));
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            MODERATORS_PART / 2
        );
    }

    #[tokio::test]
    async fn should_fall_back_to_the_signer_for_the_gas_and_the_whole_fee_when_a_preferred_sponsor_falls_short(
    ) {
        let setup = game(
            GasFeesPaidBy::PreferContractOwner,
            "fixed",
            MODERATORS_PART / 2,
            dash_to_credits!(0.1),
            None,
        );
        let transition = setup
            .card_creation(GasFeesPaidBy::PreferContractOwner)
            .await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        let gas = total_fee(&result);
        // The signer is not the contract owner, so they owe both parts.
        assert_eq!(
            setup.credits(&setup.user, &tx),
            dash_to_credits!(0.1) - gas - OWNER_PART - MODERATORS_PART
        );
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            MODERATORS_PART / 2
        );
        assert_eq!(pots(&setup, &tx), (OWNER_PART, MODERATORS_PART));
    }

    #[tokio::test]
    async fn should_refuse_unpaid_a_signer_who_covers_the_gas_but_not_the_fee() {
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "fixed",
            dash_to_credits!(0.1),
            MODERATORS_PART,
            None,
        );
        let transition = setup.card_creation(GasFeesPaidBy::DocumentOwner).await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_eq!(unpaid_codes(&result), vec![IDENTITY_INSUFFICIENT_BALANCE]);
        assert_eq!(pots(&setup, &tx), (0, 0));
        assert_eq!(setup.credits(&setup.user, &tx), MODERATORS_PART);
    }

    #[tokio::test]
    async fn should_charge_no_fee_for_a_transition_that_fails() {
        // The user holds 5 gold and a card costs 10: the creation fails on the token balance,
        // a paid rejection that bumps the nonce instead of creating the card.
        let setup = game_with_gold(
            GasFeesPaidBy::DocumentOwner,
            "fixed",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            5,
            None,
        );
        let transition = setup.card_creation(GasFeesPaidBy::DocumentOwner).await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_matches!(result, PaidConsensusError { .. });
        let gas = total_fee(&result);
        assert_eq!(
            setup.credits(&setup.user, &tx),
            dash_to_credits!(0.1) - gas,
            "a failed transition pays its gas and nothing else"
        );
        assert_eq!(pots(&setup, &tx), (0, 0));
    }

    #[tokio::test]
    async fn should_include_principal_in_archive_settlement_against_the_key_budget() {
        let mode = GasFeesPaidBy::DocumentOwner;
        let funds = dash_to_credits!(1);
        let principal = OWNER_PART + MODERATORS_PART;
        let setup_with_budget = |budget| {
            let mut setup = game(mode, "fixed", funds, funds, Some(budget));
            setup.platform_version = PlatformVersion::latest();
            let mut state = setup.platform.state.load().as_ref().clone();
            state.set_current_protocol_version_in_consensus(
                PlatformVersion::latest().protocol_version,
            );
            setup.platform.state.store(Arc::new(state));
            setup
        };
        let setup = setup_with_budget(funds);
        let st = setup.card_creation(mode).await;
        assert!(setup.check_tx(&st).is_empty());
        let tx = setup.platform.drive.grove.start_transaction();
        let SuccessfulExecution {
            estimated_fees: Some(estimate),
            fee_result: fee,
            ..
        } = setup.process(&st, &tx)
        else {
            panic!("expected creation")
        };
        assert_eq!(
            fee.archive_fee,
            6750 * st.serialize_to_bytes().unwrap().len() as u64
        );
        assert_eq!(
            setup
                .platform
                .drive
                .fetch_identity_key_remaining_budget(
                    setup.user.id().to_buffer(),
                    setup.user_key.id(),
                    Some(&tx),
                    PlatformVersion::latest()
                )
                .unwrap(),
            Some(funds - principal - fee.total_base_fee())
        );
        // Only metered processing is allowed to overrun the key budget.
        let short = principal + estimate.storage_fee + estimate.archive_fee - 1;
        let setup = setup_with_budget(short);
        let st = setup.card_creation(mode).await;
        assert_eq!(
            setup.check_tx(&st),
            vec![IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED]
        );
        let tx = setup.platform.drive.grove.start_transaction();
        assert_matches!(setup.process(&st, &tx), UnpaidConsensusError(_));
    }

    #[tokio::test]
    async fn should_count_the_fee_against_the_budget_of_the_signing_key() {
        // A budget that covers the storage of a card but not the fee on top of it.
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "fixed",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            Some(MODERATORS_PART),
        );
        let transition = setup.card_creation(GasFeesPaidBy::DocumentOwner).await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_eq!(
            unpaid_codes(&result),
            vec![IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED]
        );
        assert_eq!(pots(&setup, &tx), (0, 0));
    }

    /// `game` whose card also has a rarity that the next block draws.
    fn game_that_draws(
        offered: GasFeesPaidBy,
        owner_credits: Credits,
        user_credits: Credits,
        user_key_budget: Option<Credits>,
    ) -> Sponsorship {
        Sponsorship::build_customized(
            PlatformVersion::latest(),
            offered,
            false,
            owner_credits,
            user_credits,
            15,
            user_key_budget,
            |contract| {
                let card = contract
                    .document_types_mut()
                    .get_mut("card")
                    .expect("expected the card document type");
                let position = card.schema()["properties"]
                    .as_map()
                    .expect("expected the properties")
                    .len() as u32;
                card.schema_mut()["properties"]
                    .insert(
                        "rarity".to_string(),
                        platform_value!({
                            "type": "integer", "minimum": 1, "maximum": 100,
                            "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                            "position": position
                        }),
                    )
                    .expect("expected to add the rarity");
                declare_action_fees(
                    contract,
                    "card",
                    card_action_fees("fixed"),
                    true,
                    PlatformVersion::latest(),
                );
                let card = contract.document_type_for_name("card").expect("the card");
                assert!(card.random_draw_work() > 0);
            },
        )
    }

    /// A create that draws, costs gold and owes an action fee pays each once, whoever pays the
    /// gas. The seed price is processing: the pots, which the owner and the holders of fee shares
    /// are paid from, hold the action fee alone.
    #[tokio::test]
    async fn should_charge_the_seed_the_token_cost_and_the_action_fee_once_each() {
        let funds = dash_to_credits!(0.1);
        let seed_price = PlatformVersion::latest().fee_version.random_draw.seed_price;
        for (payer, owner_part) in [
            (GasFeesPaidBy::DocumentOwner, OWNER_PART),
            // The contract owner owes no part to itself without fee shares
            (GasFeesPaidBy::ContractOwner, 0),
        ] {
            let setup = game_that_draws(payer, funds, funds, None);
            let transition = setup.card_creation(payer).await;
            assert_eq!(setup.check_tx(&transition), Vec::<u32>::new(), "{payer:?}");
            let tx = setup.platform.drive.grove.start_transaction();
            let credits_before = credits_in_trees(&setup, &tx);

            let result = setup.process(&transition, &tx);

            let SuccessfulExecution {
                estimated_fees: Some(estimated),
                fee_result: charged,
                ..
            } = &result
            else {
                panic!("{payer:?}: {result:?}");
            };
            assert!(
                charged.processing_fee > seed_price,
                "{payer:?}: {charged:?}"
            );
            assert!(
                charged.processing_fee < 2 * seed_price,
                "{payer:?}: {charged:?}"
            );
            assert!(estimated.total_base_fee() >= charged.total_base_fee());
            let gas = total_fee(&result);
            assert_eq!(credits_before - credits_in_trees(&setup, &tx), gas);
            assert_eq!(pots(&setup, &tx), (owner_part, MODERATORS_PART));
            let left = funds - gas - owner_part - MODERATORS_PART;
            let (user, contract_owner) = match payer {
                GasFeesPaidBy::DocumentOwner => (left, funds),
                _ => (funds, left),
            };
            assert_eq!(setup.credits(&setup.user, &tx), user, "{payer:?}");
            assert_eq!(
                setup.credits(&setup.contract_owner, &tx),
                contract_owner,
                "{payer:?}"
            );
            assert_eq!(setup.gold(&setup.user, &tx), 5, "{payer:?}");
        }
    }

    /// The budget of the signing key has to hold the seed price before the create is executed,
    /// and is debited with what the create is charged.
    #[tokio::test]
    async fn should_count_the_seed_price_against_the_budget_of_the_signing_key() {
        let funds = dash_to_credits!(0.1);
        let mode = GasFeesPaidBy::DocumentOwner;
        let principal = OWNER_PART + MODERATORS_PART;
        let setup = game_that_draws(mode, funds, funds, Some(funds));
        let transition = setup.card_creation(mode).await;
        let tx = setup.platform.drive.grove.start_transaction();
        let SuccessfulExecution {
            estimated_fees: Some(estimated),
            fee_result: charged,
            ..
        } = setup.process(&transition, &tx)
        else {
            panic!("expected the creation");
        };
        let remaining = setup.platform.drive.fetch_identity_key_remaining_budget(
            setup.user.id().to_buffer(),
            setup.user_key.id(),
            Some(&tx),
            PlatformVersion::latest(),
        );
        assert_eq!(
            remaining.expect("expected to read the budget"),
            Some(funds - principal - charged.total_base_fee())
        );

        let seed_price = PlatformVersion::latest().fee_version.random_draw.seed_price;
        let needed = principal + estimated.storage_fee + estimated.archive_fee + seed_price;
        for (budget, refused) in [(needed, false), (needed - 1, true)] {
            let setup = game_that_draws(mode, funds, funds, Some(budget));
            let transition = setup.card_creation(mode).await;
            let codes = match refused {
                true => vec![IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED],
                false => vec![],
            };
            assert_eq!(setup.check_tx(&transition), codes, "{budget}");
            let tx = setup.platform.drive.grove.start_transaction();
            let result = setup.process(&transition, &tx);
            match refused {
                true => assert_eq!(unpaid_codes(&result), codes),
                false => assert_matches!(result, SuccessfulExecution { .. }),
            }
        }
    }

    #[tokio::test]
    async fn should_price_by_the_fee_schedule_in_the_first_block_of_an_epoch() {
        // State transitions execute before the end of the block, where an epoch is initialized,
        // so in the first block of an epoch its tree holds no fee multiplier yet. The fee is
        // then priced by the multiplier the epoch is about to be initialized with.
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "feeMultiplier",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        let schedule_multiplier = setup
            .platform_version
            .fee_version
            .uses_version_fee_multiplier_permille
            .expect("expected the fee schedule to set a multiplier");
        let transition = setup.card_creation(GasFeesPaidBy::DocumentOwner).await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process_in(
            &transition,
            &BlockInfo {
                epoch: Epoch::new(7).expect("expected epoch 7"),
                ..Default::default()
            },
            &tx,
        );

        assert_matches!(result, SuccessfulExecution { .. });
        assert_eq!(
            pots(&setup, &tx),
            (
                OWNER_PART * schedule_multiplier / 1_000,
                MODERATORS_PART * schedule_multiplier / 1_000
            )
        );
    }

    const DOCUMENT_ACTION_FEE_AGREEMENT_NOT_SET: u32 = 40132;
    const DOCUMENT_ACTION_FEE_AGREEMENT_MISMATCH: u32 = 40133;
    const DOCUMENT_ACTION_FEE_MULTIPLIER_NOT_TOLERATED: u32 = 40134;

    fn paid_codes(result: &StateTransitionExecutionResult) -> Vec<u32> {
        match result {
            PaidConsensusError { error, .. } => vec![error.code()],
            other => panic!("expected a paid rejection, got {other:?}"),
        }
    }

    /// Sets the fee multiplier of epoch 0, the epoch the harness executes in
    fn set_fee_multiplier(setup: &Sponsorship, fee_multiplier_permille: u64) {
        let mut batch = GroveDbOpBatch::new();
        batch.push(
            Epoch::new(0)
                .expect("expected epoch 0")
                .update_fee_multiplier_operation(fee_multiplier_permille),
        );
        setup
            .platform
            .drive
            .grove_apply_batch(batch, false, None, &setup.platform_version.drive)
            .expect("expected to set the multiplier of epoch 0");
    }

    /// Processes `transition` and expects a paid rejection with `code` that charged the gas
    /// of a nonce bump and no fee.
    fn assert_refused_without_a_fee(setup: &Sponsorship, transition: &StateTransition, code: u32) {
        assert_eq!(setup.check_tx(transition), vec![code]);
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(transition, &tx);

        assert_eq!(paid_codes(&result), vec![code]);
        assert_eq!(
            setup.credits(&setup.user, &tx),
            dash_to_credits!(0.1) - total_fee(&result),
            "a refused transition pays its gas and nothing else"
        );
        assert_eq!(pots(setup, &tx), (0, 0));
    }

    #[tokio::test]
    async fn should_refuse_a_transition_that_does_not_say_what_it_agrees_to_pay() {
        for pricing in ["fixed", "feeMultiplier"] {
            let setup = game(
                GasFeesPaidBy::DocumentOwner,
                pricing,
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
                None,
            );
            let transition = setup
                .card_creation_agreeing(GasFeesPaidBy::DocumentOwner, None)
                .await;

            assert_refused_without_a_fee(
                &setup,
                &transition,
                DOCUMENT_ACTION_FEE_AGREEMENT_NOT_SET,
            );
        }
    }

    #[tokio::test]
    async fn should_refuse_an_agreement_to_other_amounts_than_the_declared_ones() {
        // What a signer holds when the contract owner changed the fee after they read it:
        // an agreement to the old amounts, higher or lower, for either pot.
        for (owner, moderators) in [
            (OWNER_PART - 1, MODERATORS_PART),
            (OWNER_PART + 1, MODERATORS_PART),
            (OWNER_PART, MODERATORS_PART - 1),
            (OWNER_PART, MODERATORS_PART + 1),
            (MODERATORS_PART, OWNER_PART),
        ] {
            let setup = game(
                GasFeesPaidBy::DocumentOwner,
                "fixed",
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
                None,
            );
            let transition = setup
                .card_creation_agreeing(
                    GasFeesPaidBy::DocumentOwner,
                    Some(DocumentActionFeeAgreement::for_declared_fee(
                        ActionFeePricing::Fixed,
                        DocumentActionFee { owner, moderators },
                        setup.fee_schedule_multiplier(),
                    )),
                )
                .await;

            assert_refused_without_a_fee(
                &setup,
                &transition,
                DOCUMENT_ACTION_FEE_AGREEMENT_MISMATCH,
            );
        }
    }

    #[tokio::test]
    async fn should_refuse_an_agreement_to_another_pricing_than_the_declared_one() {
        for (declared, agreed) in [
            ("fixed", ActionFeePricing::FeeMultiplier),
            ("feeMultiplier", ActionFeePricing::Fixed),
        ] {
            let setup = game(
                GasFeesPaidBy::DocumentOwner,
                declared,
                dash_to_credits!(0.1),
                dash_to_credits!(0.1),
                None,
            );
            let transition = setup
                .card_creation_agreeing(
                    GasFeesPaidBy::DocumentOwner,
                    Some(DocumentActionFeeAgreement::for_declared_fee(
                        agreed,
                        DocumentActionFee {
                            owner: OWNER_PART,
                            moderators: MODERATORS_PART,
                        },
                        setup.fee_schedule_multiplier(),
                    )),
                )
                .await;

            assert_refused_without_a_fee(
                &setup,
                &transition,
                DOCUMENT_ACTION_FEE_AGREEMENT_MISMATCH,
            );
        }
    }

    #[tokio::test]
    async fn should_accept_a_fee_multiplier_that_rose_within_the_tolerance() {
        // Signed knowing a multiplier of 1000 and accepting 20% more; the epoch's is 1200.
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "feeMultiplier",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        set_fee_multiplier(&setup, 1_200);
        let transition = setup
            .card_creation_agreeing(
                GasFeesPaidBy::DocumentOwner,
                setup.card_action_fee_agreement(
                    DocumentTransitionActionType::Create,
                    AgreedFeeMultiplier {
                        known_permille: 1_000,
                        increase_tolerance_percent: 20,
                    },
                ),
            )
            .await;
        assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        // What is charged follows the multiplier of the epoch, not the one the signer knew.
        assert_eq!(
            pots(&setup, &tx),
            (OWNER_PART * 6 / 5, MODERATORS_PART * 6 / 5)
        );
    }

    #[tokio::test]
    async fn should_refuse_a_fee_multiplier_that_rose_beyond_the_tolerance() {
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "feeMultiplier",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        set_fee_multiplier(&setup, 1_201);
        let transition = setup
            .card_creation_agreeing(
                GasFeesPaidBy::DocumentOwner,
                setup.card_action_fee_agreement(
                    DocumentTransitionActionType::Create,
                    AgreedFeeMultiplier {
                        known_permille: 1_000,
                        increase_tolerance_percent: 20,
                    },
                ),
            )
            .await;

        assert_refused_without_a_fee(
            &setup,
            &transition,
            DOCUMENT_ACTION_FEE_MULTIPLIER_NOT_TOLERATED,
        );
    }

    #[tokio::test]
    async fn should_drop_a_transition_from_the_mempool_once_the_fee_multiplier_outran_its_tolerance(
    ) {
        // Admitted knowing a multiplier of 1000 and accepting 20% more; the epoch's multiplier
        // then moves while the transition waits. A block refuses the transition as a paid
        // nonce bump (`should_refuse_a_fee_multiplier_that_rose_beyond_the_tolerance`), so the
        // recheck judges the agreement again, off the multiplier read now, and drops it first.
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "feeMultiplier",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        let transition = setup
            .card_creation_agreeing(
                GasFeesPaidBy::DocumentOwner,
                setup.card_action_fee_agreement(
                    DocumentTransitionActionType::Create,
                    AgreedFeeMultiplier {
                        known_permille: 1_000,
                        increase_tolerance_percent: 20,
                    },
                ),
            )
            .await;
        assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
        assert_eq!(
            setup.check_tx_at(&transition, Recheck),
            Vec::<u32>::new(),
            "nothing moved"
        );

        set_fee_multiplier(&setup, 1_200);
        assert_eq!(
            setup.check_tx_at(&transition, Recheck),
            Vec::<u32>::new(),
            "a rise within the tolerance keeps the transition"
        );

        set_fee_multiplier(&setup, 1_201);
        assert_eq!(
            setup.check_tx_at(&transition, Recheck),
            vec![DOCUMENT_ACTION_FEE_MULTIPLIER_NOT_TOLERATED],
            "a rise beyond the tolerance drops it"
        );
        // What the block would have done with it, had the recheck let it through.
        let tx = setup.platform.drive.grove.start_transaction();
        assert_eq!(
            paid_codes(&setup.process(&transition, &tx)),
            vec![DOCUMENT_ACTION_FEE_MULTIPLIER_NOT_TOLERATED]
        );
        drop(tx);

        set_fee_multiplier(&setup, 900);
        assert_eq!(
            setup.check_tx_at(&transition, Recheck),
            Vec::<u32>::new(),
            "a multiplier that fell back is always accepted"
        );
    }

    #[tokio::test]
    async fn should_drop_a_transition_from_the_mempool_once_the_declared_amounts_changed() {
        // A contract update may not change the amounts of a document type yet
        // (`validate_action_fees_unchanged`), so the contract is rewritten in Drive as one
        // will be once a moderation charter sets the moderators part. The recheck reads the
        // contract again through the transformer and judges the agreement against what it
        // declares now.
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "fixed",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        let transition = setup.card_creation(GasFeesPaidBy::DocumentOwner).await;
        assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
        assert_eq!(setup.check_tx_at(&transition, Recheck), Vec::<u32>::new());

        let mut raised = setup.contract.clone();
        declare_action_fees(
            &mut raised,
            "card",
            platform_value!({
                "pricing": "fixed",
                "create": {"owner": OWNER_PART, "moderators": MODERATORS_PART + 1},
            }),
            true,
            setup.platform_version,
        );
        raised.increment_version();
        setup
            .platform
            .drive
            .update_contract(
                &raised,
                BlockInfo::default(),
                true,
                None,
                setup.platform_version,
            )
            .expect("expected to rewrite the contract with the raised moderators part");

        assert_eq!(
            setup.check_tx_at(&transition, Recheck),
            vec![DOCUMENT_ACTION_FEE_AGREEMENT_MISMATCH]
        );
        let tx = setup.platform.drive.grove.start_transaction();
        assert_eq!(
            paid_codes(&setup.process(&transition, &tx)),
            vec![DOCUMENT_ACTION_FEE_AGREEMENT_MISMATCH]
        );
    }

    #[tokio::test]
    async fn should_drop_a_sponsored_transition_from_the_mempool_once_the_fee_multiplier_outran_its_tolerance(
    ) {
        // A signer under the fee minimum who relies on the contract owner's sponsorship is
        // rechecked against the state in full, on another route through check tx; the
        // agreement is judged again on that route too.
        let setup = game(
            GasFeesPaidBy::ContractOwner,
            "feeMultiplier",
            dash_to_credits!(0.1),
            0,
            None,
        );
        let transition = setup
            .card_creation_agreeing(
                GasFeesPaidBy::ContractOwner,
                setup.card_action_fee_agreement(
                    DocumentTransitionActionType::Create,
                    AgreedFeeMultiplier {
                        known_permille: 1_000,
                        increase_tolerance_percent: 20,
                    },
                ),
            )
            .await;
        assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
        assert_eq!(setup.check_tx_at(&transition, Recheck), Vec::<u32>::new());

        set_fee_multiplier(&setup, 1_200);
        assert_eq!(setup.check_tx_at(&transition, Recheck), Vec::<u32>::new());

        set_fee_multiplier(&setup, 1_201);
        assert_eq!(
            setup.check_tx_at(&transition, Recheck),
            vec![DOCUMENT_ACTION_FEE_MULTIPLIER_NOT_TOLERATED]
        );
    }

    #[tokio::test]
    async fn should_accept_a_fee_multiplier_that_fell() {
        let setup = game(
            GasFeesPaidBy::DocumentOwner,
            "feeMultiplier",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        set_fee_multiplier(&setup, 500);
        let transition = setup
            .card_creation_agreeing(
                GasFeesPaidBy::DocumentOwner,
                setup.card_action_fee_agreement(
                    DocumentTransitionActionType::Create,
                    AgreedFeeMultiplier {
                        known_permille: 1_000,
                        increase_tolerance_percent: 0,
                    },
                ),
            )
            .await;
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        assert_eq!(pots(&setup, &tx), (OWNER_PART / 2, MODERATORS_PART / 2));
    }

    #[tokio::test]
    async fn should_require_the_agreement_of_a_sponsored_transition_too() {
        // The contract owner pays the gas and the fee, and a preference can fall back to the
        // signer, so who pays changes nothing: the transition says what it agrees to.
        let setup = game(
            GasFeesPaidBy::ContractOwner,
            "fixed",
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            None,
        );
        let transition = setup
            .card_creation_agreeing(GasFeesPaidBy::ContractOwner, None)
            .await;

        assert_refused_without_a_fee(&setup, &transition, DOCUMENT_ACTION_FEE_AGREEMENT_NOT_SET);
    }

    #[tokio::test]
    async fn should_ignore_an_agreement_on_an_action_that_charges_nothing() {
        // The harness without action fees: the card type charges nothing for a creation.
        let setup = Sponsorship::build_customized(
            PlatformVersion::latest(),
            GasFeesPaidBy::DocumentOwner,
            false,
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            15,
            None,
            |_| {},
        );
        let transition = setup
            .card_creation_agreeing(
                GasFeesPaidBy::DocumentOwner,
                Some(DocumentActionFeeAgreement::for_declared_fee(
                    ActionFeePricing::Fixed,
                    DocumentActionFee {
                        owner: OWNER_PART,
                        moderators: MODERATORS_PART,
                    },
                    setup.fee_schedule_multiplier(),
                )),
            )
            .await;
        assert_eq!(setup.check_tx(&transition), Vec::<u32>::new());
        let tx = setup.platform.drive.grove.start_transaction();

        let result = setup.process(&transition, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        assert_eq!(
            setup.credits(&setup.user, &tx),
            dash_to_credits!(0.1) - total_fee(&result)
        );
    }

    #[tokio::test]
    async fn should_refuse_a_base_carrying_an_agreement_at_protocol_version_13() {
        // Version 2 of the document base cannot decode on 4.1 software, so while protocol
        // version 13 is active new software treats a batch carrying one as inactive: the same
        // refusal, charging nothing, that every format added since the fork gets. The version
        // 1 base that protocol version 13 builds keeps working, which
        // `should_ignore_who_is_asked_to_pay_the_gas_at_protocol_version_13` covers.
        let platform_version =
            PlatformVersion::get(13).expect("expected protocol version 13 to exist");
        let setup = Sponsorship::build_customized(
            platform_version,
            GasFeesPaidBy::DocumentOwner,
            false,
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            15,
            None,
            |_| {},
        );
        let (document, entropy) = setup.card_of(&setup.user);
        let transition = BatchTransition::new_document_creation_transition_from_document(
            document,
            setup
                .contract
                .document_type_for_name("card")
                .expect("expected the card document type"),
            entropy.0,
            &setup.user_key,
            2,
            0,
            None,
            &setup.user_signer,
            platform_version,
            Some(StateTransitionCreationOptions {
                base_feature_version: Some(2),
                action_fee_agreement: Some(DocumentActionFeeAgreement::for_declared_fee(
                    ActionFeePricing::Fixed,
                    DocumentActionFee {
                        owner: OWNER_PART,
                        moderators: MODERATORS_PART,
                    },
                    AgreedFeeMultiplier {
                        known_permille: 1_000,
                        increase_tolerance_percent: 0,
                    },
                )),
                ..Default::default()
            }),
        )
        .await
        .expect("expected a batch transition");

        let tx = setup.platform.drive.grove.start_transaction();
        let result = setup.process(&transition, &tx);
        assert!(
            matches!(
                &result,
                UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::StateTransitionNotActiveError(error)
                )) if error.state_transition_type().starts_with("DocumentsBatch")
                    && error.current_protocol_version() == 13
                    && error.required_protocol_version() == 14
            ),
            "expected the batch to be inactive before protocol version 14, got {result:?}"
        );
        assert_eq!(setup.credits(&setup.user, &tx), dash_to_credits!(0.1));
    }

    /// What each action on a card costs on top of the gas, all to the contract owner: every
    /// amount is different, so a fee charged for the wrong action shows.
    const CREATE_FEE: Credits = 1_000;
    const REPLACE_FEE: Credits = 2_000;
    const DELETE_FEE: Credits = 3_000;
    const TRANSFER_FEE: Credits = 4_000;
    const UPDATE_PRICE_FEE: Credits = 5_000;
    const PURCHASE_FEE: Credits = 6_000;

    #[tokio::test]
    async fn should_charge_each_action_its_own_fee() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        // A card that can be replaced, priced, purchased, transferred and deleted.
        let mut contract = json_document_to_contract(
            "tests/supporting_files/contract/crypto-card-game/crypto-card-game-direct-purchase-documents-mutable.json",
            true,
            platform_version,
        )
        .expect("expected the card game contract");
        declare_action_fees(
            &mut contract,
            "card",
            platform_value!({
                "pricing": "fixed",
                "create": {"owner": CREATE_FEE},
                "replace": {"owner": REPLACE_FEE},
                "delete": {"owner": DELETE_FEE},
                "transfer": {"owner": TRANSFER_FEE},
                "update_price": {"owner": UPDATE_PRICE_FEE},
                "purchase": {"owner": PURCHASE_FEE},
            }),
            false,
            platform_version,
        );
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply the contract");
        let card = contract
            .document_type_for_name("card")
            .expect("expected the card document type");

        let (seller, seller_signer, seller_key) =
            setup_identity(&mut platform, 958, dash_to_credits!(1));
        let (buyer, buyer_signer, buyer_key) =
            setup_identity(&mut platform, 450, dash_to_credits!(1));

        let mut rng = StdRng::seed_from_u64(433);
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut document = card
            .random_document_with_identifier_and_entropy(
                &mut rng,
                seller.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card, &entropy.0, 1, platform_version)
            .expect("expected to set the document id");
        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let tx = platform.drive.grove.start_transaction();
        let state = platform.state.load();
        let owner_pot = |tx: &Transaction| {
            platform
                .drive
                .fetch_contract_fee_pot(
                    contract.id(),
                    ContractFeePot::Owner,
                    Some(tx),
                    platform_version,
                )
                .expect("expected to fetch the owner pot")
                .credits
        };
        // Processes `transition` and returns what it added to the owner pot.
        let charged = |transition: StateTransition, action: &str| {
            let before = owner_pot(&tx);
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition
                        .serialize_to_bytes()
                        .expect("expected to serialize")],
                    &state,
                    &BlockInfo::default(),
                    &tx,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process the state transition");
            assert_matches!(
                result.execution_results().as_slice(),
                [SuccessfulExecution { .. }],
                "{action}"
            );
            owner_pot(&tx) - before
        };
        let by = |identity: &Identity| identity.id();
        let signed_by_the_seller: (&IdentityPublicKey, &SimpleSigner) =
            (&seller_key, &seller_signer);
        let signed_by_the_buyer: (&IdentityPublicKey, &SimpleSigner) = (&buyer_key, &buyer_signer);

        let creation = BatchTransition::new_document_creation_transition_from_document(
            document.clone(),
            card,
            entropy.0,
            signed_by_the_seller.0,
            1,
            0,
            None,
            signed_by_the_seller.1,
            platform_version,
            agreeing_to(card, DocumentTransitionActionType::Create),
        )
        .await
        .expect("expected the creation");
        assert_eq!(charged(creation, "create"), CREATE_FEE);

        document.set("attack", 5.into());
        document.bump_revision();
        let replacement = BatchTransition::new_document_replacement_transition_from_document(
            document.clone(),
            card,
            signed_by_the_seller.0,
            2,
            0,
            None,
            signed_by_the_seller.1,
            platform_version,
            agreeing_to(card, DocumentTransitionActionType::Replace),
        )
        .await
        .expect("expected the replacement");
        assert_eq!(charged(replacement, "replace"), REPLACE_FEE);

        document.bump_revision();
        let price = dash_to_credits!(0.1);
        let price_update = BatchTransition::new_document_update_price_transition_from_document(
            document.clone(),
            card,
            price,
            signed_by_the_seller.0,
            3,
            0,
            None,
            signed_by_the_seller.1,
            platform_version,
            agreeing_to(card, DocumentTransitionActionType::UpdatePrice),
        )
        .await
        .expect("expected the price update");
        assert_eq!(charged(price_update, "update_price"), UPDATE_PRICE_FEE);

        document.bump_revision();
        let purchase = BatchTransition::new_document_purchase_transition_from_document(
            document.clone(),
            card,
            by(&buyer),
            price,
            signed_by_the_buyer.0,
            1,
            0,
            None,
            signed_by_the_buyer.1,
            platform_version,
            agreeing_to(card, DocumentTransitionActionType::Purchase),
        )
        .await
        .expect("expected the purchase");
        assert_eq!(charged(purchase, "purchase"), PURCHASE_FEE);

        document.set_owner_id(by(&buyer));
        document.bump_revision();
        let transfer = BatchTransition::new_document_transfer_transition_from_document(
            document.clone(),
            card,
            by(&seller),
            signed_by_the_buyer.0,
            2,
            0,
            None,
            signed_by_the_buyer.1,
            platform_version,
            agreeing_to(card, DocumentTransitionActionType::Transfer),
        )
        .await
        .expect("expected the transfer");
        assert_eq!(charged(transfer, "transfer"), TRANSFER_FEE);

        document.set_owner_id(by(&seller));
        document.bump_revision();
        let deletion = BatchTransition::new_document_deletion_transition_from_document(
            document,
            card,
            signed_by_the_seller.0,
            4,
            0,
            None,
            signed_by_the_seller.1,
            platform_version,
            agreeing_to(card, DocumentTransitionActionType::Delete),
        )
        .await
        .expect("expected the deletion");
        assert_eq!(charged(deletion, "delete"), DELETE_FEE);
    }

    fn pots_of(
        platform: &TempPlatform<MockCoreRPCLike>,
        contract_id: Identifier,
        tx: &Transaction,
        platform_version: &PlatformVersion,
    ) -> (Credits, Credits) {
        let pot = |pot| {
            platform
                .drive
                .fetch_contract_fee_pot(contract_id, pot, Some(tx), platform_version)
                .expect("expected to fetch the pot")
                .credits
        };
        (pot(ContractFeePot::Owner), pot(ContractFeePot::Moderators))
    }

    /// The agreement to what `document_type` declares for `action`, at the fee multiplier of
    /// the fee schedule
    fn agreeing_to(
        document_type: DocumentTypeRef,
        action: DocumentTransitionActionType,
    ) -> Option<StateTransitionCreationOptions> {
        Some(StateTransitionCreationOptions {
            action_fee_agreement: DocumentActionFeeAgreement::for_document_type_action(
                document_type,
                action,
                AgreedFeeMultiplier {
                    known_permille: 1_000,
                    increase_tolerance_percent: 0,
                },
            ),
            ..Default::default()
        })
    }

    /// What the seller asks for the card they put up for sale: 0.01 Dash
    const CARD_PRICE: Credits = 1_000_000_000;

    /// Who creates the card and puts it up for sale
    #[derive(Clone, Copy)]
    enum Seller {
        ContractOwner,
        User,
    }

    /// A purchase fee of `owner_part` for the contract owner and `MODERATORS_PART` for the
    /// moderation team
    fn purchase_fee(owner_part: Credits) -> Value {
        platform_value!({
            "pricing": "fixed",
            "purchase": {"owner": owner_part, "moderators": MODERATORS_PART},
        })
    }

    /// `card_priced_at` with a price of `CARD_PRICE`, at the latest protocol version
    async fn card_for_sale(seller: Seller, purchase_fee: Value) -> (Sponsorship, Document) {
        card_priced_at(CARD_PRICE, seller, purchase_fee, PlatformVersion::latest()).await
    }

    /// The card game of the sponsorship tests, on a chain running `platform_version`, with a
    /// card `seller` created and priced at `price`, committed so that check tx sees it, and the
    /// card as a purchase of it carries it. A purchase charges `purchase_fee` to whoever pays the
    /// gas, and its token cost offers that the contract owner pays it.
    async fn card_priced_at(
        price: Credits,
        seller: Seller,
        purchase_fee: Value,
        platform_version: &'static PlatformVersion,
    ) -> (Sponsorship, Document) {
        let setup = Sponsorship::build_customized(
            platform_version,
            GasFeesPaidBy::DocumentOwner,
            false,
            dash_to_credits!(0.1),
            dash_to_credits!(0.1),
            15,
            None,
            move |contract| {
                let offered: u8 = GasFeesPaidBy::ContractOwner.into();
                contract
                    .document_types_mut()
                    .get_mut("card")
                    .expect("expected the card document type")
                    .schema_mut()
                    .get_mut("tokenCost")
                    .expect("expected to get the token cost")
                    .expect("expected the token cost to be set")
                    .get_mut("purchase")
                    .expect("expected to get the purchase token cost")
                    .expect("expected the purchase token cost to be set")
                    .set_value("gasFeesPaidBy", offered.into())
                    .expect("expected to offer that the contract owner pays the gas");
                declare_action_fees(contract, "card", purchase_fee, true, platform_version);
            },
        );
        let (seller, seller_key, seller_signer) = match seller {
            Seller::ContractOwner => {
                // The contract owner pays for their card in gold like anybody else; the user
                // holds gold from the start.
                add_tokens_to_identity_in(&setup, 15);
                (
                    &setup.contract_owner,
                    &setup.contract_owner_key,
                    &setup.contract_owner_signer,
                )
            }
            Seller::User => (&setup.user, &setup.user_key, &setup.user_signer),
        };
        // The price costs the second token.
        add_tokens_to_identity(
            &setup.platform,
            calculate_token_id(setup.contract.id().as_bytes(), 1).into(),
            seller.id(),
            1,
        );
        let card_type = setup
            .contract
            .document_type_for_name("card")
            .expect("expected the card document type");

        let tx = setup.platform.drive.grove.start_transaction();
        let creation = setup
            .card_creation_by(
                seller,
                seller_key,
                seller_signer,
                Some(GasFeesPaidBy::DocumentOwner),
            )
            .await;
        assert_matches!(setup.process(&creation, &tx), SuccessfulExecution { .. });
        let (mut card, _) = setup.card_of(seller);
        card.bump_revision();
        let price_update = BatchTransition::new_document_update_price_transition_from_document(
            card.clone(),
            card_type,
            price,
            seller_key,
            3,
            0,
            Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                payment_token_contract_id: None,
                token_contract_position: 1,
                minimum_token_cost: None,
                maximum_token_cost: Some(1),
                gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
            })),
            seller_signer,
            setup.platform_version,
            None,
        )
        .await
        .expect("expected the price update");
        assert_matches!(
            setup.process(&price_update, &tx),
            SuccessfulExecution { .. }
        );
        setup
            .platform
            .drive
            .grove
            .commit_transaction(tx)
            .unwrap()
            .expect("expected to commit the card for sale");
        card.bump_revision();
        (setup, card)
    }

    #[tokio::test]
    async fn should_process_batch_only_while_the_signer_and_key_cover_both_purchases() {
        let v = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let mut contract = json_document_to_contract(
            "tests/supporting_files/contract/crypto-card-game/crypto-card-game-direct-purchase-documents-mutable.json",
            true, v,
        ).unwrap();
        let action = CARD_PRICE + 50_000_000;
        declare_action_fees(
            &mut contract,
            "card",
            platform_value!({
                "pricing": "fixed", "purchase": {"owner": action},
            }),
            false,
            v,
        );
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                v,
            )
            .unwrap();
        let card = contract.document_type_for_name("card").unwrap();
        let (seller, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1));
        let mut cards = Vec::new();
        let mut rng = StdRng::seed_from_u64(431);
        let tx = platform.drive.grove.start_transaction();
        for nonce in [1, 3] {
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut doc = card
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    seller.id(),
                    entropy,
                    DocumentFieldFillType::DoNotFillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    v,
                )
                .unwrap();
            doc.set_id_for_creation(card, &entropy.0, nonce, v).unwrap();
            doc.set("attack", (nonce as u32).into());
            doc.set("defense", 7.into());
            let creation = BatchTransition::new_document_creation_transition_from_document(
                doc.clone(),
                card,
                entropy.0,
                &key,
                nonce,
                0,
                None,
                &signer,
                v,
                agreeing_to(card, DocumentTransitionActionType::Create),
            )
            .await
            .unwrap();
            doc.bump_revision();
            let price = BatchTransition::new_document_update_price_transition_from_document(
                doc.clone(),
                card,
                CARD_PRICE,
                &key,
                nonce + 1,
                0,
                None,
                &signer,
                v,
                agreeing_to(card, DocumentTransitionActionType::UpdatePrice),
            )
            .await
            .unwrap();
            for st in [creation, price] {
                assert_matches!(
                    process_alone(&platform, &st, &BlockInfo::default(), &tx, v),
                    SuccessfulExecution { .. }
                );
            }
            doc.bump_revision();
            cards.push(doc);
        }
        platform
            .drive
            .grove
            .commit_transaction(tx)
            .unwrap()
            .unwrap();
        // Both prices fit the floor. One price plus its action fee fits alone,
        // but both action fees together exceed the constrained balance or key.
        let short = 2 * CARD_PRICE + action;
        let full = 3 * CARD_PRICE + 2 * action;
        let principal_and_processing = 2 * CARD_PRICE
            + 2 * v
                .fee_version
                .state_transition_min_fees
                .document_batch_sub_transition;
        let mut requirement = None;
        // The exact floor depends on the serialized size of the signed purchase pair.
        for (seed, balance, budget, code) in [
            (411, Some(short), full, Some(IDENTITY_INSUFFICIENT_BALANCE)),
            (414, None, full, Some(IDENTITY_INSUFFICIENT_BALANCE)),
            (
                412,
                Some(full),
                short,
                Some(IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED),
            ),
            (413, Some(full), full, None),
        ] {
            let (mut buyer, signer, key) = setup_identity_without_adding_it(seed, 0);
            buyer.add_public_key(key.clone().with_limits(Some(budget), None));
            let mut purchases = Vec::new();
            for (index, doc) in cards.iter().enumerate() {
                purchases.push(
                    BatchTransition::new_document_purchase_transition_from_document(
                        doc.clone(),
                        card,
                        buyer.id(),
                        CARD_PRICE,
                        &key,
                        index as u64 + 1,
                        0,
                        None,
                        &signer,
                        v,
                        agreeing_to(card, DocumentTransitionActionType::Purchase),
                    )
                    .await
                    .unwrap(),
                );
            }
            let batch = signed_pair(purchases.remove(0), purchases.remove(0), &signer, &key).await;
            let raw = batch.serialize_to_bytes().unwrap();
            let floor = principal_and_processing
                + archive_fee(ArchiveBytes::legacy(raw.len() as u64), v).unwrap();
            let balance = balance.unwrap_or(floor);
            buyer.set_balance(balance);
            platform
                .drive
                .add_new_identity(buyer.clone(), false, &BlockInfo::default(), true, None, v)
                .unwrap();
            for level in [FirstTimeCheck, Recheck] {
                let result = check(&platform, &raw, &[], level, &batch_version()).unwrap();
                assert_eq!(
                    result.errors.first().map(ErrorWithCode::code),
                    code,
                    "{result:?}"
                );
                if let [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(
                    error,
                ))] = result.errors.as_slice()
                {
                    // Even when one action fee alone is out of reach, report
                    // the same price for retrying the entire batch.
                    assert_eq!(error.balance, balance);
                    assert!(
                        error.required_balance > 2 * (CARD_PRICE + action),
                        "{error:?}"
                    );
                    assert_eq!(
                        *requirement.get_or_insert(error.required_balance),
                        error.required_balance
                    );
                }
                assert_eq!(
                    result.data.unwrap().item_index,
                    code.map(|_| u32::from(balance != floor))
                );
            }
            let tx = platform.drive.grove.start_transaction();
            let before = balance_of(&platform, &seller, &tx, v);
            let result = process_batch_pair(&platform, &batch, &tx);
            if balance == floor {
                assert!(
                    matches!(&result, UnpaidConsensusError(error) if error.code() == IDENTITY_INSUFFICIENT_BALANCE),
                    "{result:?}"
                );
            } else if let Some(code) = code {
                let PaidConsensusError {
                    item_index: Some(1),
                    error,
                    actual_fees,
                    ..
                } = &result
                else {
                    panic!("{result:?}")
                };
                assert_eq!(error.code(), code);
                assert_eq!(balance_of(&platform, &seller, &tx, v), before);
                assert_eq!(
                    balance_of(&platform, &buyer, &tx, v),
                    balance - actual_fees.total_base_fee()
                );
            } else {
                let SuccessfulExecution { fee_result, .. } = &result else {
                    panic!("{result:?}");
                };
                let refund = fee_result
                    .fee_refunds
                    .calculate_refunds_amount_for_identity(seller.id())
                    .unwrap_or_default();
                assert_eq!(
                    balance_of(&platform, &seller, &tx, v),
                    before + 2 * CARD_PRICE + refund
                );
                let charge = 2 * (CARD_PRICE + action) + fee_result.total_base_fee();
                assert_eq!(balance_of(&platform, &buyer, &tx, v), balance - charge);
                assert_eq!(
                    platform
                        .drive
                        .fetch_identity_key_remaining_budget(
                            buyer.id().to_buffer(),
                            key.id(),
                            Some(&tx),
                            v
                        )
                        .unwrap(),
                    Some(budget - charge)
                );
            }
        }
    }

    /// The user's purchase of `card`, asking `requested` for the gas
    async fn purchase_of(
        setup: &Sponsorship,
        card: Document,
        requested: GasFeesPaidBy,
    ) -> StateTransition {
        purchase_by(
            setup,
            card,
            (&setup.user, &setup.user_key, &setup.user_signer),
            CARD_PRICE,
            requested,
        )
        .await
    }

    /// `buyer`'s purchase of `card` for `price`, with their first identity contract nonce,
    /// asking `requested` for the gas
    async fn purchase_by(
        setup: &Sponsorship,
        card: Document,
        (buyer, buyer_key, buyer_signer): (&Identity, &IdentityPublicKey, &SimpleSigner),
        price: Credits,
        requested: GasFeesPaidBy,
    ) -> StateTransition {
        let card_type = setup
            .contract
            .document_type_for_name("card")
            .expect("expected the card document type");
        BatchTransition::new_document_purchase_transition_from_document(
            card,
            card_type,
            buyer.id(),
            price,
            buyer_key,
            2,
            0,
            Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                payment_token_contract_id: None,
                token_contract_position: 0,
                minimum_token_cost: None,
                maximum_token_cost: Some(3),
                gas_fees_paid_by: requested,
            })),
            buyer_signer,
            setup.platform_version,
            agreeing_to(card_type, DocumentTransitionActionType::Purchase),
        )
        .await
        .expect("expected the purchase")
    }

    /// A purchase moves its price out of the buyer's balance with its own operations, and its
    /// action fee leaves the same balance: the buyer pays both, and the credits only move.
    #[tokio::test]
    async fn should_charge_the_buyer_both_the_price_and_the_purchase_fee() {
        let (setup, card) = card_for_sale(Seller::ContractOwner, purchase_fee(OWNER_PART)).await;
        let purchase = purchase_of(&setup, card, GasFeesPaidBy::DocumentOwner).await;
        assert_check_tx_valid_at_all_levels(
            &setup.platform,
            &purchase
                .serialize_to_bytes()
                .expect("expected to serialize"),
            "a purchase owing a purchase fee",
        );
        let tx = setup.platform.drive.grove.start_transaction();
        let buyer_before = setup.credits(&setup.user, &tx);
        let seller_before = setup.credits(&setup.contract_owner, &tx);
        let credits_before = credits_in_trees(&setup, &tx);

        let result = setup.process(&purchase, &tx);

        let SuccessfulExecution { fee_result, .. } = &result else {
            panic!("expected the purchase to execute, got {result:?}");
        };
        let gas = fee_result.total_base_fee();
        let refunded_to_seller = fee_result
            .fee_refunds
            .calculate_refunds_amount_for_identity(setup.contract_owner.id())
            .unwrap_or_default();
        assert_eq!(
            setup.credits(&setup.user, &tx),
            buyer_before - CARD_PRICE - OWNER_PART - MODERATORS_PART - gas,
            "the buyer pays the price, the purchase fee and the gas"
        );
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            seller_before + CARD_PRICE + refunded_to_seller
        );
        assert_eq!(pots(&setup, &tx), (OWNER_PART, MODERATORS_PART));
        // Only the gas leaves the trees, less what the purchase refunded the seller for the
        // storage they had paid; the price and the fee only move.
        assert_eq!(
            credits_in_trees(&setup, &tx),
            credits_before - gas + refunded_to_seller
        );
    }

    /// A purchase from the contract owner whose gas they sponsor pays them the price with its
    /// own operations, and takes the moderators part of the purchase fee from the same
    /// balance: the owner gets the price less that part and the gas, and the credits only move.
    #[tokio::test]
    async fn should_pay_a_seller_who_sponsors_the_gas_the_price_less_the_moderators_part_and_the_gas(
    ) {
        purchase_from_a_seller_who_sponsors_the_gas(OWNER_PART).await;
    }

    /// Fee validation estimates the signer paying the whole fee before it settles on the
    /// sponsor, who is never charged the owner part. With an owner part that leaves the price
    /// no room below the largest balance there can be, the price and that fee would be one
    /// removal no balance covers: the estimate must still admit the purchase the sponsor pays.
    #[tokio::test]
    async fn should_admit_a_sponsored_purchase_whose_waived_owner_part_no_signer_could_pay() {
        purchase_from_a_seller_who_sponsors_the_gas(MAX_CREDITS - MODERATORS_PART - 1).await;
    }

    /// The gas fee validation estimates for `transition` when a block executes it, and whether
    /// the contract owner paid it, read off an execution in a transaction that is then thrown
    /// away. Check tx estimates differently: it does not run a batch's state validation.
    fn estimated_at_execution(
        setup: &Sponsorship,
        transition: &StateTransition,
    ) -> (Credits, bool) {
        let tx = setup.platform.drive.grove.start_transaction();
        let owner_before = setup.credits(&setup.contract_owner, &tx);
        match setup.process(transition, &tx) {
            SuccessfulExecution {
                estimated_fees: Some(estimated_fees),
                ..
            } => (
                estimated_fees.total_base_fee(),
                setup.credits(&setup.contract_owner, &tx) < owner_before,
            ),
            other => panic!("expected an execution with an estimated fee, got {other:?}"),
        }
    }

    /// Takes `credits` out of the contract owner's committed balance
    fn take_from_the_contract_owner(setup: &Sponsorship, credits: Credits) {
        setup
            .platform
            .drive
            .remove_from_identity_balance(
                setup.contract_owner.id().to_buffer(),
                credits,
                &BlockInfo::default(),
                true,
                None,
                setup.platform_version,
            )
            .expect("expected to take credits from the contract owner");
    }

    /// Execution charges the payer fee validation settled on. A purchase from a third party
    /// that owes only a moderators part is estimated lower with the buyer paying, whose fee
    /// merges into the price leaving them, than with the sponsor paying, whose fee is a write
    /// of its own. A sponsor one credit short of their own estimate is passed over by fee
    /// validation, which returns the buyer's lower estimate: the sponsor would cover that one,
    /// so asking the sponsor question again on it would charge them. Execution charges the buyer.
    #[tokio::test]
    async fn should_charge_the_buyer_when_the_sponsor_covers_only_the_buyers_estimate() {
        let (mut setup, card) = card_for_sale(
            Seller::User,
            platform_value!({
                "pricing": "fixed",
                "purchase": {"moderators": MODERATORS_PART},
            }),
        )
        .await;
        let (buyer, buyer_signer, buyer_key) =
            setup_identity(&mut setup.platform, 777, dash_to_credits!(0.1));
        add_tokens_to_identity(
            &setup.platform,
            calculate_token_id(setup.contract.id().as_bytes(), 0).into(),
            buyer.id(),
            3,
        );
        let purchase = purchase_by(
            &setup,
            card,
            (&buyer, &buyer_key, &buyer_signer),
            CARD_PRICE,
            GasFeesPaidBy::PreferContractOwner,
        )
        .await;

        // Settle the contract owner on a balance that covers the gas estimated with them paying
        // and the moderators part with nothing to spare. That gas includes reading their
        // balance, which costs less as the balance shrinks, so it is estimated again at each
        // balance left, with the owner paying, until the two agree.
        let mut owner_balance = {
            let tx = setup.platform.drive.grove.start_transaction();
            setup.credits(&setup.contract_owner, &tx)
        };
        let mut sponsor_estimate = None;
        for _ in 0..5 {
            let (estimate, sponsor_paid) = estimated_at_execution(&setup, &purchase);
            assert!(
                sponsor_paid,
                "expected the contract owner to pay with {owner_balance}"
            );
            let just_enough = estimate + MODERATORS_PART;
            if just_enough == owner_balance {
                sponsor_estimate = Some(estimate);
                break;
            }
            take_from_the_contract_owner(&setup, owner_balance - just_enough);
            owner_balance = just_enough;
        }
        let sponsor_estimate =
            sponsor_estimate.expect("expected the contract owner's balance to settle");
        // One credit less, and the owner falls short of paying.
        take_from_the_contract_owner(&setup, 1);
        let short_of_paying = owner_balance - 1;
        assert_check_tx_valid_at_all_levels(
            &setup.platform,
            &purchase
                .serialize_to_bytes()
                .expect("expected to serialize"),
            "a purchase whose preferred sponsor falls one credit short",
        );

        let tx = setup.platform.drive.grove.start_transaction();
        let buyer_before = balance_of(&setup.platform, &buyer, &tx, setup.platform_version);
        let seller_before = setup.credits(&setup.user, &tx);

        let result = setup.process(&purchase, &tx);

        let SuccessfulExecution {
            fee_result,
            estimated_fees,
            ..
        } = &result
        else {
            panic!("expected the purchase to execute, got {result:?}");
        };
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            short_of_paying,
            "the passed over sponsor pays nothing"
        );
        let buyer_estimate = estimated_fees
            .as_ref()
            .map(|estimate| estimate.total_base_fee())
            .expect("expected fee validation to return an estimate");
        assert!(
            buyer_estimate < sponsor_estimate
                && buyer_estimate + MODERATORS_PART <= short_of_paying,
            "expected fee validation to return the buyer's estimate, which the sponsor covers"
        );
        let gas = fee_result.total_base_fee();
        let refunded_to_seller = fee_result
            .fee_refunds
            .calculate_refunds_amount_for_identity(setup.user.id())
            .unwrap_or_default();
        assert_eq!(
            balance_of(&setup.platform, &buyer, &tx, setup.platform_version),
            buyer_before - CARD_PRICE - MODERATORS_PART - gas,
            "the buyer pays the price, the fee and the gas"
        );
        assert_eq!(
            setup.credits(&setup.user, &tx),
            seller_before + CARD_PRICE + refunded_to_seller
        );
        assert_eq!(pots(&setup, &tx), (0, MODERATORS_PART));
    }

    /// A buyer who pays the gas owes the price and the whole purchase fee, which fee validation
    /// knows without an estimate. When no balance could fund them, the purchase is refused
    /// unpaid for an insufficient balance before anything is estimated, rather than failing an
    /// estimate that would merge them into one removal no balance covers.
    #[tokio::test]
    async fn should_refuse_unpaid_a_buyer_who_cannot_fund_the_price_and_the_purchase_fee() {
        let (setup, card) = card_for_sale(
            Seller::ContractOwner,
            purchase_fee(MAX_CREDITS - MODERATORS_PART - 1),
        )
        .await;
        let purchase = purchase_of(&setup, card, GasFeesPaidBy::DocumentOwner).await;
        assert_eq!(
            setup.check_tx(&purchase),
            vec![IDENTITY_INSUFFICIENT_BALANCE]
        );
        let tx = setup.platform.drive.grove.start_transaction();
        let buyer_before = setup.credits(&setup.user, &tx);

        let result = setup.process(&purchase, &tx);

        assert_eq!(unpaid_codes(&result), vec![IDENTITY_INSUFFICIENT_BALANCE]);
        assert_eq!(setup.credits(&setup.user, &tx), buyer_before);
        assert_eq!(pots(&setup, &tx), (0, 0));
    }

    /// A purchase for 0 credits of `card` by a third party who asks the contract owner to pay the
    /// gas, and that buyer
    async fn sponsored_purchase_at_zero(
        setup: &mut Sponsorship,
        card: Document,
    ) -> (StateTransition, Identity) {
        let (buyer, buyer_signer, buyer_key) =
            setup_identity(&mut setup.platform, 777, dash_to_credits!(0.1));
        add_tokens_to_identity(
            &setup.platform,
            calculate_token_id(setup.contract.id().as_bytes(), 0).into(),
            buyer.id(),
            3,
        );
        let purchase = purchase_by(
            setup,
            card,
            (&buyer, &buyer_key, &buyer_signer),
            0,
            GasFeesPaidBy::ContractOwner,
        )
        .await;
        (purchase, buyer)
    }

    /// The owner stored for the only card in `tx`, and its price
    fn stored_owner_and_price(
        setup: &Sponsorship,
        tx: &Transaction,
    ) -> (Identifier, Option<Credits>) {
        let card_type = setup
            .contract
            .document_type_for_name("card")
            .expect("expected the card document type");
        let mut cards = setup
            .platform
            .drive
            .query_documents(
                DriveDocumentQuery::all_items_query(&setup.contract, card_type, None),
                None,
                false,
                Some(tx),
                Some(setup.platform_version.protocol_version),
            )
            .expect("expected to query the cards")
            .documents_owned();
        assert_eq!(cards.len(), 1);
        let card = cards.remove(0);
        let price = card
            .properties()
            .get_optional_integer(PRICE)
            .expect("expected a price to be an integer");
        (card.owner_id(), price)
    }

    /// The purchase fee and the price of 0 leave the buyer's balance as one removal, which Drive
    /// can estimate at protocol version 15 too.
    #[tokio::test]
    async fn should_sell_at_zero_with_a_purchase_fee_at_protocol_version_15() {
        purchase_at_zero_owing_a_purchase_fee(
            PlatformVersion::get(15).expect("expected protocol version 15"),
        )
        .await;
    }

    #[tokio::test]
    async fn should_sell_at_zero_with_a_purchase_fee_from_protocol_version_16() {
        purchase_at_zero_owing_a_purchase_fee(PlatformVersion::latest()).await;
    }

    /// The user buys a card priced at 0 from the contract owner, paying the gas and the purchase
    /// fee and nothing else
    async fn purchase_at_zero_owing_a_purchase_fee(platform_version: &'static PlatformVersion) {
        let (setup, card) = card_priced_at(
            0,
            Seller::ContractOwner,
            purchase_fee(OWNER_PART),
            platform_version,
        )
        .await;
        let purchase = purchase_by(
            &setup,
            card,
            (&setup.user, &setup.user_key, &setup.user_signer),
            0,
            GasFeesPaidBy::DocumentOwner,
        )
        .await;
        assert_check_tx_valid_at_all_levels(
            &setup.platform,
            &purchase
                .serialize_to_bytes()
                .expect("expected to serialize"),
            "a purchase at 0 owing a purchase fee",
        );
        let tx = setup.platform.drive.grove.start_transaction();
        let buyer_before = setup.credits(&setup.user, &tx);
        assert_eq!(
            stored_owner_and_price(&setup, &tx),
            (setup.contract_owner.id(), Some(0))
        );

        let result = setup.process(&purchase, &tx);

        assert_matches!(result, SuccessfulExecution { .. });
        assert_eq!(
            stored_owner_and_price(&setup, &tx),
            (setup.user.id(), None),
            "the buyer owns the card, which is no longer listed"
        );
        assert_eq!(
            setup.credits(&setup.user, &tx),
            buyer_before - OWNER_PART - MODERATORS_PART - total_fee(&result),
            "the buyer pays the purchase fee and the gas"
        );
        assert_eq!(pots(&setup, &tx), (OWNER_PART, MODERATORS_PART));
    }

    /// With a sponsor other than the buyer owing the purchase fee, nothing merges with the
    /// removal of 0 credits from the buyer's balance, which Drive fails to estimate before
    /// protocol version 16: an internal error, never a sale.
    #[tokio::test]
    async fn should_not_sell_at_zero_when_a_sponsor_owes_the_purchase_fee_at_protocol_version_15() {
        let (mut setup, card) = card_priced_at(
            0,
            Seller::User,
            purchase_fee(OWNER_PART),
            PlatformVersion::get(15).expect("expected protocol version 15"),
        )
        .await;
        let (purchase, buyer) = sponsored_purchase_at_zero(&mut setup, card).await;
        let tx = setup.platform.drive.grove.start_transaction();
        let root_before = root_hash(&setup, &tx);

        let result = setup.process(&purchase, &tx);

        assert_matches!(
            result,
            InternalError(message) if message.contains("critical balance overflow")
        );
        assert_eq!(root_hash(&setup, &tx), root_before, "nothing is written");
        assert_eq!(
            balance_of(&setup.platform, &buyer, &tx, setup.platform_version),
            dash_to_credits!(0.1)
        );
    }

    /// The sponsor pays the gas and the purchase fee, less the owner part it would pay to itself,
    /// so a buyer without any credits gets a free card too.
    #[tokio::test]
    async fn should_sell_at_zero_when_a_sponsor_owes_the_purchase_fee_from_protocol_version_16() {
        for buyers_credits in [dash_to_credits!(0.1), 0] {
            let (mut setup, card) = card_priced_at(
                0,
                Seller::User,
                purchase_fee(OWNER_PART),
                PlatformVersion::latest(),
            )
            .await;
            let (purchase, buyer) = sponsored_purchase_at_zero(&mut setup, card).await;
            setup
                .platform
                .drive
                .remove_from_identity_balance(
                    buyer.id().to_buffer(),
                    dash_to_credits!(0.1) - buyers_credits,
                    &BlockInfo::default(),
                    true,
                    None,
                    setup.platform_version,
                )
                .expect("expected to leave the buyer its credits");
            assert_check_tx_valid_at_all_levels(
                &setup.platform,
                &purchase
                    .serialize_to_bytes()
                    .expect("expected to serialize"),
                "a sponsored purchase at 0",
            );
            let tx = setup.platform.drive.grove.start_transaction();
            let sponsor_before = setup.credits(&setup.contract_owner, &tx);
            let seller_before = setup.credits(&setup.user, &tx);
            let credits_before = credits_in_trees(&setup, &tx);

            let result = setup.process(&purchase, &tx);

            let SuccessfulExecution { fee_result, .. } = &result else {
                panic!("expected the purchase to execute, got {result:?}");
            };
            let gas = fee_result.total_base_fee();
            let refunded_to_seller = fee_result
                .fee_refunds
                .calculate_refunds_amount_for_identity(setup.user.id())
                .unwrap_or_default();
            assert_eq!(
                stored_owner_and_price(&setup, &tx),
                (buyer.id(), None),
                "the buyer owns the card, which is no longer listed"
            );
            assert_eq!(
                balance_of(&setup.platform, &buyer, &tx, setup.platform_version),
                buyers_credits,
                "the buyer pays nothing"
            );
            assert_eq!(
                setup.credits(&setup.user, &tx),
                seller_before + refunded_to_seller,
                "the seller gets a storage refund and no price"
            );
            assert_eq!(
                setup.credits(&setup.contract_owner, &tx),
                sponsor_before - MODERATORS_PART - gas
            );
            assert_eq!(pots(&setup, &tx), (0, MODERATORS_PART));
            assert_eq!(
                credits_in_trees(&setup, &tx),
                credits_before - gas + refunded_to_seller
            );
        }
    }

    fn root_hash(setup: &Sponsorship, tx: &Transaction) -> [u8; 32] {
        setup
            .platform
            .drive
            .grove
            .root_hash(Some(tx), &setup.platform_version.drive.grove_version)
            .unwrap()
            .expect("expected the root hash")
    }

    /// The user buys the card for sale, with an owner part of `owner_part`, from the contract
    /// owner, who sponsors the gas; checks it through check tx and what execution moves
    async fn purchase_from_a_seller_who_sponsors_the_gas(owner_part: Credits) {
        let (setup, card) = card_for_sale(Seller::ContractOwner, purchase_fee(owner_part)).await;
        let purchase = purchase_of(&setup, card, GasFeesPaidBy::ContractOwner).await;
        assert_check_tx_valid_at_all_levels(
            &setup.platform,
            &purchase
                .serialize_to_bytes()
                .expect("expected to serialize"),
            "a sponsored purchase from the sponsor owing a purchase fee",
        );
        let tx = setup.platform.drive.grove.start_transaction();
        let buyer_before = setup.credits(&setup.user, &tx);
        let seller_before = setup.credits(&setup.contract_owner, &tx);
        let credits_before = credits_in_trees(&setup, &tx);

        let result = setup.process(&purchase, &tx);

        let SuccessfulExecution { fee_result, .. } = &result else {
            panic!("expected the purchase to execute, got {result:?}");
        };
        let gas = fee_result.total_base_fee();
        let refunded_to_seller = fee_result
            .fee_refunds
            .calculate_refunds_amount_for_identity(setup.contract_owner.id())
            .unwrap_or_default();
        assert_eq!(
            setup.credits(&setup.user, &tx),
            buyer_before - CARD_PRICE,
            "the buyer pays the price only"
        );
        assert_eq!(
            setup.credits(&setup.contract_owner, &tx),
            seller_before + CARD_PRICE + refunded_to_seller - MODERATORS_PART - gas,
            "the seller gets the price and pays the moderators part and the gas"
        );
        assert_eq!(
            pots(&setup, &tx),
            (0, MODERATORS_PART),
            "the contract owner never pays into their own owner pot"
        );
        assert_eq!(
            credits_in_trees(&setup, &tx),
            credits_before - gas + refunded_to_seller
        );
    }

    /// A contested document's creation moves the prefunded voting balance out of its creator's
    /// balance with its own operations, and its action fee leaves the same balance: the
    /// creator pays both, and the credits only move.
    #[tokio::test]
    async fn should_charge_the_creator_of_a_contested_document_both_the_voting_fund_and_the_creation_fee(
    ) {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        // A copy of DPNS under another id: its domains are contested, and no data trigger
        // asks for a preorder.
        let mut contract = json_document_to_contract(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
            true,
            platform_version,
        )
        .expect("expected the contested contract");
        declare_action_fees(
            &mut contract,
            "domain",
            platform_value!({
                "pricing": "fixed",
                "create": {"owner": OWNER_PART, "moderators": MODERATORS_PART},
            }),
            true,
            platform_version,
        );
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply the contract");
        let domain = contract
            .document_type_for_name("domain")
            .expect("expected the domain document type");

        let (creator, signer, key) = setup_identity(&mut platform, 93, dash_to_credits!(1));

        let mut rng = StdRng::seed_from_u64(433);
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut document = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                creator.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(domain, &entropy.0, 1, platform_version)
            .expect("expected to set the document id");
        document.set("parentDomainName", "dash".into());
        document.set("normalizedParentDomainName", "dash".into());
        document.set("label", "quantum".into());
        document.set("normalizedLabel", "quantum".into());
        document.set("records.identity", creator.id().into());
        document.set("subdomainRules.allowSubdomains", false.into());

        let creation = BatchTransition::new_document_creation_transition_from_document(
            document,
            domain,
            entropy.0,
            &key,
            1,
            0,
            None,
            &signer,
            platform_version,
            agreeing_to(domain, DocumentTransitionActionType::Create),
        )
        .await
        .expect("expected the creation");
        let voting_fund = platform_version
            .fee_version
            .vote_resolution_fund_fees
            .contested_document_vote_resolution_fund_required_amount;

        assert_check_tx_valid_at_all_levels(
            &platform,
            &creation
                .serialize_to_bytes()
                .expect("expected to serialize"),
            "a contested creation owing a creation fee",
        );
        let tx = platform.drive.grove.start_transaction();
        let creator_before = balance_of(&platform, &creator, &tx, platform_version);
        let credits_before = credits_in_trees_of(&platform, &tx, platform_version);

        let result = process_alone(
            &platform,
            &creation,
            &BlockInfo::default(),
            &tx,
            platform_version,
        );

        let SuccessfulExecution { fee_result, .. } = &result else {
            panic!("expected the creation to execute, got {result:?}");
        };
        let gas = fee_result.total_base_fee();
        assert_eq!(
            balance_of(&platform, &creator, &tx, platform_version),
            creator_before - voting_fund - OWNER_PART - MODERATORS_PART - gas,
            "the creator pays the voting fund, the creation fee and the gas"
        );
        assert_eq!(
            pots_of(&platform, contract.id(), &tx, platform_version),
            (OWNER_PART, MODERATORS_PART)
        );
        // Only the gas leaves the trees; the voting fund and the fee only move.
        assert_eq!(
            credits_in_trees_of(&platform, &tx, platform_version),
            credits_before - gas
        );
    }
}
