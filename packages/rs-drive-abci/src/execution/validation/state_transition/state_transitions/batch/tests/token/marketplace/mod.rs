//! Token marketplace listings (protocol version 17): a holder of a tradeable token lists an
//! amount for sale (`PlaceAsk`), which moves the tokens into escrow and records an `ask` in the
//! token market contract; a buyer takes part or all of it (`FillAsk`), paying the seller in
//! credits; the seller withdraws what is left (`CancelOrder`).
use super::*;
use crate::execution::check_tx::CheckTxLevel;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::state_transitions_processing_result::StateTransitionsProcessingResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::accessors::v1::DataContractV1Setters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration_convention::accessors::v0::{
    TokenConfigurationConventionV0Getters, TokenConfigurationConventionV0Setters,
};
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::associated_token::token_keeps_history_rules::accessors::v0::TokenKeepsHistoryRulesV0Setters;
use dpp::data_contract::associated_token::token_marketplace_rules::accessors::v0::TokenMarketplaceRulesV0Setters;
use dpp::data_contract::associated_token::token_marketplace_rules::v0::TokenTradeMode;
use dpp::data_contract::DataContract;
use dpp::document::Document;
use dpp::fee::Credits;
use dpp::group::GroupStateTransitionInfo;
use dpp::prelude::{Identity, IdentityPublicKey};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_place_ask_transition::v0::TokenPlaceAskTransitionV0;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::SystemDataContract;
use dpp::tokens::calculate_token_id;
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::token_order::TokenOrder;
use dpp::tokens::token_order_side::TokenOrderSide;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::token_transition::token_place_ask_transition_action::TokenPlaceAskTransitionActionV0;
use drive::error::proof::ProofError;
use drive::error::Error as DriveError;
use simple_signer::signer::SimpleSigner;
use std::sync::Arc;

/// 10 credits per base unit of a token with 8 decimals.
const PRICE: Credits = 1_000_000_000;

/// The basic token contract gives its owner this many base units.
const BASE_SUPPLY: u64 = 100_000;

fn make_token_tradeable(token_configuration: &mut TokenConfiguration) {
    make_token_tradeable_with_min_fill(token_configuration, 1);
}

/// The token is tradeable, its orders filled `min_fill` base units at least.
fn make_token_tradeable_with_min_fill(token_configuration: &mut TokenConfiguration, min_fill: u64) {
    token_configuration
        .as_v0_mut()
        .marketplace_rules
        .set_trade_mode(TokenTradeMode::Tradeable { min_fill });
}

/// A tradeable market whose token's orders are filled 100 base units at least.
fn market_with_min_fill_100() -> Market {
    market_with(
        |token_configuration: &mut TokenConfiguration| {
            make_token_tradeable_with_min_fill(token_configuration, 100)
        },
        dash_to_credits!(1.0),
    )
}

fn make_token_tradeable_and_pausable(token_configuration: &mut TokenConfiguration) {
    make_token_tradeable(token_configuration);
    token_configuration.set_emergency_action_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
        authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
        admin_action_takers: AuthorizedActionTakers::NoOne,
        changing_authorized_action_takers_to_no_one_allowed: false,
        changing_admin_action_takers_to_no_one_allowed: false,
        self_changing_admin_action_takers_allowed: false,
    }));
}

struct Party {
    identity: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    /// The next identity contract nonce of this party for the token's contract.
    nonce: u64,
}

impl Party {
    fn id(&self) -> Identifier {
        self.identity.id()
    }

    fn take_nonce(&mut self) -> u64 {
        let nonce = self.nonce;
        self.nonce += 1;
        nonce
    }
}

struct Market {
    platform: TempPlatform<MockCoreRPCLike>,
    contract: DataContract,
    token_id: Identifier,
    /// The contract owner, who holds the whole base supply.
    seller: Party,
    buyer: Party,
}

fn market_with(
    token_configuration_modification: impl FnOnce(&mut TokenConfiguration),
    buyer_credits: Credits,
) -> Market {
    market_with_member(token_configuration_modification, buyer_credits, false).0
}

/// `market_with`, and when `with_member` a third identity that forms the contract's group 0
/// with the seller, each with power 1 of the 2 the group requires.
fn market_with_member(
    token_configuration_modification: impl FnOnce(&mut TokenConfiguration),
    buyer_credits: Credits,
    with_member: bool,
) -> (Market, Option<Party>) {
    let platform_version = PlatformVersion::latest();
    let mut platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();

    let mut rng = StdRng::seed_from_u64(70415);
    let mut new_party = |platform: &mut TempPlatform<MockCoreRPCLike>, credits: Credits| {
        let (identity, signer, key) = setup_identity(platform, rng.gen(), credits);
        Party {
            identity,
            signer,
            key,
            nonce: 2,
        }
    };
    let seller = new_party(&mut platform, dash_to_credits!(1.0));
    let buyer = new_party(&mut platform, buyer_credits);
    let member = with_member.then(|| new_party(&mut platform, dash_to_credits!(1.0)));
    let groups = member.as_ref().map(|member| {
        [(
            0,
            Group::V0(GroupV0 {
                members: [(seller.id(), 1), (member.id(), 1)].into(),
                required_power: 2,
            }),
        )]
        .into()
    });

    let (contract, token_id) = create_token_contract_with_owner_identity(
        &mut platform,
        seller.id(),
        Some(token_configuration_modification),
        None,
        groups,
        None,
        platform_version,
    );

    (
        Market {
            platform,
            contract,
            token_id,
            seller,
            buyer,
        },
        member,
    )
}

/// The guarantee the proof of a marketplace transition gives. A listing's binds its execution:
/// the order's document carries an id only this transition derives, and its terms, also once
/// fills have changed what is left. An offer's document does not carry the buyer's signed
/// `max_total_price`, so offers signed with different limits leave the same document. A fill
/// leaves a balance snapshot and a cancel an absence, which the order being filled entirely would
/// leave too. Those proofs only authenticate the state.
fn marketplace_proof_guarantee(
    transition: &StateTransition,
) -> Option<StateTransitionProofGuarantee> {
    let StateTransition::Batch(batch) = transition else {
        return None;
    };
    match batch.first_transition()? {
        BatchedTransitionRef::Token(TokenTransition::PlaceAsk(_)) => {
            Some(StateTransitionProofGuarantee::ExecutionProved)
        }
        BatchedTransitionRef::Token(
            TokenTransition::PlaceBid(_)
            | TokenTransition::FillAsk(_)
            | TokenTransition::FillBid(_)
            | TokenTransition::CancelOrder(_),
        ) => Some(StateTransitionProofGuarantee::AffectedState),
        _ => None,
    }
}

/// The verified result, once the proof's guarantee is the one `claimed` earns.
fn checked_result(
    claimed: &StateTransition,
    outcome: StateTransitionProofOutcome,
) -> StateTransitionProofResult {
    if let Some(expected) = marketplace_proof_guarantee(claimed) {
        assert_eq!(
            outcome.guarantee(),
            expected,
            "the proof's guarantee for this marketplace transition"
        );
    }
    outcome.into_result()
}

fn tradeable_market() -> Market {
    market_with(make_token_tradeable, dash_to_credits!(1.0))
}

fn at_time(time_ms: u64) -> BlockInfo {
    BlockInfo {
        time_ms,
        ..BlockInfo::default()
    }
}

impl Market {
    fn process_at(
        &mut self,
        transition: &StateTransition,
        block_info: &BlockInfo,
    ) -> StateTransitionsProcessingResult {
        self.process_in_one_block(&[transition], block_info)
    }

    /// Processes `transitions` in order in one block transaction, committed after the last.
    fn process_in_one_block(
        &mut self,
        transitions: &[&StateTransition],
        block_info: &BlockInfo,
    ) -> StateTransitionsProcessingResult {
        let platform_version = PlatformVersion::latest();
        let serialized: Vec<Vec<u8>> = transitions
            .iter()
            .map(|transition| {
                transition
                    .serialize_to_bytes()
                    .expect("expected the batch to serialize")
            })
            .collect();
        let platform_state = self.platform.state.load();
        let transaction = self.platform.drive.grove.start_transaction();
        let processing_result = self
            .platform
            .platform
            .process_raw_state_transitions(
                &serialized,
                &platform_state,
                block_info,
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process the batch");
        self.platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the batch");
        processing_result
    }

    /// What check_tx refuses `transition` with.
    fn check_tx(&self, transition: &StateTransition) -> Vec<ConsensusError> {
        let platform_version = PlatformVersion::latest();
        let serialized = transition
            .serialize_to_bytes()
            .expect("expected the batch to serialize");
        let platform_state = self.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &self.platform.drive,
            state: &platform_state,
            config: &self.platform.config,
            core_rpc: &self.platform.core_rpc,
        };
        self.platform
            .check_tx(
                &serialized,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to be able to check tx")
            .errors
    }

    fn process(&mut self, transition: &StateTransition) -> StateTransitionsProcessingResult {
        self.process_at(transition, &BlockInfo::default())
    }

    fn assert_executes(&mut self, transition: &StateTransition, block_info: &BlockInfo) {
        let processing_result = self.process_at(transition, block_info);
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }],
            "expected the batch to execute: {:?}",
            processing_result.execution_results()
        );
    }

    /// A listing by the seller, and its order id.
    async fn place_ask(&mut self, amount: u64, price: Credits) -> (StateTransition, Identifier) {
        let platform_version = PlatformVersion::latest();
        let nonce = self.seller.take_nonce();
        let order_id = TokenOrderSide::Ask.order_id(self.token_id, self.seller.id(), nonce);
        let transition = BatchTransition::new_token_place_ask_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            amount,
            price,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the listing");
        (transition, order_id)
    }

    /// A fill by the buyer.
    async fn fill_ask(
        &mut self,
        order_id: Identifier,
        min_amount: u64,
        max_amount: u64,
        max_total_price: Credits,
    ) -> StateTransition {
        let platform_version = PlatformVersion::latest();
        let nonce = self.buyer.take_nonce();
        BatchTransition::new_token_fill_ask_transition(
            self.token_id,
            self.buyer.id(),
            self.contract.id(),
            0,
            order_id,
            min_amount,
            max_amount,
            max_total_price,
            &self.buyer.key,
            nonce,
            0,
            &self.buyer.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the fill")
    }

    /// A fill by the seller of their own listing.
    async fn seller_fill_ask(&mut self, order_id: Identifier) -> StateTransition {
        let platform_version = PlatformVersion::latest();
        let nonce = self.seller.take_nonce();
        BatchTransition::new_token_fill_ask_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            order_id,
            1,
            u64::MAX >> 1,
            u64::MAX >> 1,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the fill")
    }

    /// A cancel by the seller, or by the buyer when `by_buyer`.
    async fn cancel(&mut self, order_id: Identifier, by_buyer: bool) -> StateTransition {
        let platform_version = PlatformVersion::latest();
        let party = if by_buyer {
            &mut self.buyer
        } else {
            &mut self.seller
        };
        let nonce = party.take_nonce();
        BatchTransition::new_token_cancel_order_transition(
            self.token_id,
            party.id(),
            self.contract.id(),
            0,
            order_id,
            TokenOrderSide::Ask,
            &party.key,
            nonce,
            0,
            &party.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the cancel")
    }

    async fn pause(&mut self) {
        let platform_version = PlatformVersion::latest();
        let nonce = self.seller.take_nonce();
        let transition = BatchTransition::new_token_emergency_action_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            TokenEmergencyAction::Pause,
            None,
            None,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the pause");
        self.assert_executes(&transition, &BlockInfo::default());
    }

    /// The seller, the contract owner, changes the token's decimals.
    /// The seller transfers `amount` to the buyer.
    async fn transfer_to_buyer(&mut self, amount: u64) {
        let platform_version = PlatformVersion::latest();
        let nonce = self.seller.take_nonce();
        let transfer = BatchTransition::new_token_transfer_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            amount,
            self.buyer.id(),
            None,
            None,
            None,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the transfer");
        self.assert_executes(&transfer, &BlockInfo::default());
    }

    /// The seller, the contract owner, freezes the buyer's token account.
    async fn freeze_the_buyer(&mut self) {
        let platform_version = PlatformVersion::latest();
        let nonce = self.seller.take_nonce();
        let freeze = BatchTransition::new_token_freeze_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            self.buyer.id(),
            None,
            None,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the freeze");
        self.assert_executes(&freeze, &BlockInfo::default());
    }

    /// A listing by the buyer, and its order id.
    async fn buyer_places_ask(
        &mut self,
        amount: u64,
        price: Credits,
    ) -> (StateTransition, Identifier) {
        let platform_version = PlatformVersion::latest();
        let nonce = self.buyer.take_nonce();
        let order_id = TokenOrderSide::Ask.order_id(self.token_id, self.buyer.id(), nonce);
        let transition = BatchTransition::new_token_place_ask_transition(
            self.token_id,
            self.buyer.id(),
            self.contract.id(),
            0,
            amount,
            price,
            &self.buyer.key,
            nonce,
            0,
            &self.buyer.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the listing");
        (transition, order_id)
    }

    /// A fill by the seller of up to `max_amount` of the listing `order_id`.
    async fn seller_fills_ask(&mut self, order_id: Identifier, max_amount: u64) -> StateTransition {
        let platform_version = PlatformVersion::latest();
        let nonce = self.seller.take_nonce();
        BatchTransition::new_token_fill_ask_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            order_id,
            1,
            max_amount,
            u64::MAX >> 1,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the fill")
    }

    /// Replaces the contract a client verifies with by the one stored now, as a client that
    /// fetches it again sees it.
    fn refresh_contract(&mut self) {
        let platform_version = PlatformVersion::latest();
        self.contract = self
            .platform
            .drive
            .get_contract_with_fetch_info(
                self.contract.id().to_buffer(),
                false,
                None,
                platform_version,
            )
            .expect("expected to fetch the token's contract")
            .expect("expected the token's contract")
            .contract
            .clone();
    }

    async fn set_decimals(&mut self, decimals: u8) {
        let platform_version = PlatformVersion::latest();
        let mut conventions = self
            .contract
            .tokens()
            .get(&0)
            .expect("expected the token")
            .conventions()
            .clone();
        conventions.set_decimals(decimals);
        let nonce = self.seller.take_nonce();
        let transition = BatchTransition::new_token_config_update_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            TokenConfigurationChangeItem::Conventions(conventions),
            None,
            None,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the conventions update");
        self.assert_executes(&transition, &BlockInfo::default());
    }

    /// Sets the token's minimum fill to `min_fill`, as the seller, through a configuration
    /// update of its trade mode.
    async fn set_min_fill(&mut self, min_fill: u64) {
        let platform_version = PlatformVersion::latest();
        let nonce = self.seller.take_nonce();
        let transition = BatchTransition::new_token_config_update_transition(
            self.token_id,
            self.seller.id(),
            self.contract.id(),
            0,
            TokenConfigurationChangeItem::MarketplaceTradeMode(TokenTradeMode::Tradeable {
                min_fill,
            }),
            None,
            None,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the trade mode update");
        self.assert_executes(&transition, &BlockInfo::default());
    }

    /// A listing by the seller of the token at `position` of the contract `contract_id`, with
    /// the seller's identity contract nonce `nonce` for that contract.
    async fn place_ask_naming(
        &mut self,
        contract_id: Identifier,
        position: u16,
        nonce: u64,
    ) -> StateTransition {
        let platform_version = PlatformVersion::latest();
        BatchTransition::new_token_place_ask_transition(
            Identifier::from(calculate_token_id(contract_id.as_bytes(), position)),
            self.seller.id(),
            contract_id,
            position,
            1_000,
            PRICE,
            &self.seller.key,
            nonce,
            0,
            &self.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the listing")
    }

    /// The identity contract nonce `identity_id` last used for the token's contract.
    fn contract_nonce(&self, identity_id: Identifier) -> Option<u64> {
        self.platform
            .drive
            .fetch_identity_contract_nonce(
                identity_id.to_buffer(),
                self.contract.id().to_buffer(),
                true,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to fetch the nonce")
    }

    fn token_balance(&self, identity_id: Identifier) -> Option<u64> {
        self.platform
            .drive
            .fetch_identity_token_balance(
                self.token_id.to_buffer(),
                identity_id.to_buffer(),
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to fetch the token balance")
    }

    fn credit_balance(&self, identity_id: Identifier) -> Credits {
        self.platform
            .drive
            .fetch_identity_balance(identity_id.to_buffer(), None, PlatformVersion::latest())
            .expect("expected to fetch the credit balance")
            .expect("expected the identity to have a balance")
    }

    fn escrow(&self, order_id: Identifier) -> Option<u64> {
        self.platform
            .drive
            .fetch_token_order_escrow(
                self.token_id.to_buffer(),
                order_id.to_buffer(),
                None,
                &mut vec![],
                PlatformVersion::latest(),
            )
            .expect("expected to fetch the escrow")
    }

    fn listing(&self, order_id: Identifier) -> Option<TokenOrder> {
        let platform_version = PlatformVersion::latest();
        let token_market_contract = self
            .platform
            .drive
            .token_market_contract_fetch_info(platform_version)
            .expect("expected the token market contract");
        let (document, _) = self
            .platform
            .drive
            .fetch_token_order_document(
                &token_market_contract.contract,
                TokenOrderSide::Ask,
                order_id,
                &BlockInfo::default().epoch,
                None,
                platform_version,
            )
            .expect("expected to fetch the listing");
        document.map(|document| {
            TokenOrder::from_document(&document, TokenOrderSide::Ask)
                .expect("expected the listing to read as an order")
        })
    }

    fn assert_supply_balanced(&self) {
        let total = self
            .platform
            .drive
            .calculate_total_tokens_balance(None, PlatformVersion::latest())
            .expect("expected to calculate the total tokens balance");
        assert!(
            total.ok().expect("expected the totals to add up"),
            "expected the token supply to stay balanced: {total:?}"
        );
    }

    /// Proves the executed transition the way the node answers a wait, and verifies the proof
    /// the way the SDK does, returning the verifier's error rather than panicking on it.
    /// Proves `proved` the way the node answers a wait and verifies that proof against
    /// `claimed`, with the verifier's contract lookup answering `contract`.
    fn verify_proof_of_as(
        &self,
        proved: &StateTransition,
        claimed: &StateTransition,
        contract: &DataContract,
    ) -> Result<StateTransitionProofResult, DriveError> {
        let platform_version = PlatformVersion::latest();
        let proof = self
            .platform
            .drive
            .prove_state_transition(proved, None, platform_version)
            .expect("expected to prove the executed batch")
            .into_data()
            .expect("expected proof bytes");
        let contract = Arc::new(contract.clone());
        let lookup = |_id: &Identifier| Ok(Some(Arc::clone(&contract)));
        Drive::verify_state_transition_was_executed_with_proof(
            claimed,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .map(|(root_hash, outcome)| {
            assert_eq!(
                root_hash,
                self.committed_root(),
                "the proof authenticates the committed state"
            );
            checked_result(claimed, outcome)
        })
    }

    fn prove_and_try_verify(
        &self,
        transition: &StateTransition,
    ) -> Result<StateTransitionProofResult, DriveError> {
        let platform_version = PlatformVersion::latest();
        let proof = self
            .platform
            .drive
            .prove_state_transition(transition, None, platform_version)
            .expect("expected to prove the executed batch")
            .into_data()
            .expect("expected proof bytes");
        let contract = Arc::new(self.contract.clone());
        let lookup = |_id: &Identifier| Ok(Some(Arc::clone(&contract)));
        Drive::verify_state_transition_was_executed_with_proof(
            transition,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .map(|(root_hash, outcome)| {
            assert_eq!(
                root_hash,
                self.committed_root(),
                "the proof authenticates the committed state"
            );
            checked_result(transition, outcome)
        })
    }

    /// Proves the executed transition the way the node answers a wait, and verifies the proof
    /// the way the SDK does.
    fn prove_and_verify(&self, transition: &StateTransition) -> StateTransitionProofResult {
        let platform_version = PlatformVersion::latest();
        let proof = self
            .platform
            .drive
            .prove_state_transition(transition, None, platform_version)
            .expect("expected to prove the executed batch")
            .into_data()
            .expect("expected proof bytes");
        let contract = Arc::new(self.contract.clone());
        let lookup = |_id: &Identifier| Ok(Some(Arc::clone(&contract)));
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            transition,
            &BlockInfo::default(),
            proof.as_slice(),
            &lookup,
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(
            root_hash,
            self.committed_root(),
            "the proof authenticates the committed state"
        );
        checked_result(transition, outcome)
    }

    /// The root of the state committed so far, which a client authenticates a proof against.
    fn committed_root(&self) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(None, &PlatformVersion::latest().drive.grove_version)
            .value
            .expect("expected the committed Drive root")
    }
}

#[tokio::test]
async fn should_move_listed_tokens_into_escrow_and_record_the_listing() {
    let mut market = market_with_min_fill_100();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    assert_eq!(
        market.token_balance(market.seller.id()),
        Some(BASE_SUPPLY - 1_000)
    );
    assert_eq!(market.escrow(order_id), Some(1_000));
    let listing = market.listing(order_id).expect("expected the listing");
    assert_eq!(
        listing,
        TokenOrder {
            id: order_id,
            side: TokenOrderSide::Ask,
            maker_id: market.seller.id(),
            token_id: market.token_id,
            price: PRICE,
            amount: 1_000,
            remaining: 1_000,
            escrow: 0,
            decimals: 8,
        }
    );
    market.assert_supply_balanced();

    let StateTransitionProofResult::VerifiedDocuments(documents) = market.prove_and_verify(&place)
    else {
        panic!("expected the listing's document to be proved");
    };
    let document: &Document = documents
        .get(&order_id)
        .and_then(Option::as_ref)
        .expect("expected the proof to hold the listing");
    assert_eq!(
        TokenOrder::from_document(document, TokenOrderSide::Ask).expect("expected an order"),
        listing
    );
}

/// `transition` with group action information on its one token transition, which no executed
/// placement carries: the node refuses it on a placement.
fn with_group_info(transition: &StateTransition) -> StateTransition {
    let StateTransition::Batch(BatchTransition::V1(mut batch)) = transition.clone() else {
        panic!("expected a batch of token transitions");
    };
    let BatchedTransition::Token(token_transition) = &mut batch.transitions[0] else {
        panic!("expected a token transition");
    };
    token_transition
        .base_mut()
        .set_using_group_info(Some(GroupStateTransitionInfo {
            group_contract_position: 0,
            action_id: Identifier::from([3; 32]),
            action_is_proposer: false,
        }));
    StateTransition::Batch(BatchTransition::V1(batch))
}

/// `transition` with the base of its one token transition changed by `change`.
fn with_base(
    transition: &StateTransition,
    change: impl FnOnce(&mut TokenBaseTransition),
) -> StateTransition {
    let StateTransition::Batch(BatchTransition::V1(mut batch)) = transition.clone() else {
        panic!("expected a batch of token transitions");
    };
    let BatchedTransition::Token(token_transition) = &mut batch.transitions[0] else {
        panic!("expected a token transition");
    };
    change(token_transition.base_mut());
    StateTransition::Batch(BatchTransition::V1(batch))
}

/// A marketplace transition's proof is read by its token id, which must be the one its contract
/// and position derive. The genuine proof of an executed listing does not verify the same
/// request re-signed naming another position of a two-token contract, or another contract,
/// with the same token id: the node refuses such a request, so it never executed.
#[tokio::test]
async fn should_not_prove_a_listing_whose_token_id_its_contract_and_position_do_not_derive() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    let mut two_tokens = market.contract.clone();
    let token = market
        .contract
        .expected_token_configuration(0)
        .expect("expected the token")
        .clone();
    two_tokens.add_token(1, token);

    for claimed in [
        with_base(&place, |base| base.set_token_contract_position(1)),
        with_base(&place, |base| {
            base.set_data_contract_id(Identifier::from([9; 32]))
        }),
    ] {
        assert_matches!(
            market.verify_proof_of_as(&place, &claimed, &two_tokens),
            Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
        );
    }
    assert_matches!(
        market.verify_proof_of_as(&place, &place, &two_tokens),
        Ok(StateTransitionProofResult::VerifiedDocuments(documents))
            if documents.get(&order_id).is_some_and(Option::is_some)
    );
}

/// A placement is never a group action: the node refuses group information on it. A listing
/// that executed, re-sent with group information and otherwise the same, is refused rather
/// than proved by its `ask`; the listing itself still proves.
#[tokio::test]
async fn should_not_prove_a_listing_carrying_group_information() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    assert_matches!(
        market.prove_and_try_verify(&with_group_info(&place)),
        Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
    );
    assert_matches!(
        market.prove_and_verify(&place),
        StateTransitionProofResult::VerifiedDocuments(documents)
            if documents.get(&order_id).is_some_and(Option::is_some)
    );
}

/// A client waiting for its listing may ask for the proof after the listing was filled. Its
/// `ask` still proves the placement after a partial fill: the order id is the transition's
/// alone, and the document holds its terms with less open. A listing filled entirely is gone:
/// its `orderPlaced` record, which the token keeps as it keeps transfer history, proves it then.
#[tokio::test]
async fn should_prove_a_listing_after_it_is_partly_filled() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    let fill = market.fill_ask(order_id, 1, 400, 4_000).await;
    market.assert_executes(&fill, &BlockInfo::default());

    let StateTransitionProofResult::VerifiedDocuments(documents) = market.prove_and_verify(&place)
    else {
        panic!("expected the listing's document to be proved");
    };
    let order = TokenOrder::from_document(
        documents
            .get(&order_id)
            .and_then(Option::as_ref)
            .expect("expected the proof to hold the listing"),
        TokenOrderSide::Ask,
    )
    .expect("expected an order");
    assert_eq!((order.amount, order.remaining), (1_000, 600));

    let fill = market.fill_ask(order_id, 1, 600, 6_000).await;
    market.assert_executes(&fill, &BlockInfo::default());
    assert_matches!(
        market.prove_and_verify(&place),
        StateTransitionProofResult::VerifiedTokenActionWithDocument(document)
            if document.properties().get("orderId")
                == Some(&dpp::platform_value::Value::Identifier(order_id.to_buffer()))
    );
}

#[tokio::test]
async fn should_sell_part_of_a_listing_and_then_the_rest() {
    let mut market = market_with_min_fill_100();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    let seller_credits = market.credit_balance(market.seller.id());
    let buyer_credits = market.credit_balance(market.buyer.id());

    // 400 base units at 10 credits each.
    let fill = market.fill_ask(order_id, 1, 400, 4_000).await;
    market.assert_executes(&fill, &BlockInfo::default());

    assert_eq!(market.token_balance(market.buyer.id()), Some(400));
    assert_eq!(market.escrow(order_id), Some(600));
    assert_eq!(
        market.listing(order_id).map(|listing| listing.remaining),
        Some(600)
    );
    assert_eq!(
        market.credit_balance(market.seller.id()),
        seller_credits + 4_000,
        "the seller receives the price and pays nothing for the fill"
    );
    let buyer_paid = buyer_credits - market.credit_balance(market.buyer.id());
    assert!(
        buyer_paid > 4_000,
        "the buyer pays the price and the fee, paid {buyer_paid}"
    );
    market.assert_supply_balanced();
    assert_matches!(
        market.prove_and_verify(&fill),
        StateTransitionProofResult::VerifiedTokenBalance(buyer_id, 400) if buyer_id == market.buyer.id()
    );

    // A fill may ask for more than is open: it takes what is left.
    let fill = market.fill_ask(order_id, 1, 10_000, 1_000_000).await;
    market.assert_executes(&fill, &BlockInfo::default());

    assert_eq!(market.token_balance(market.buyer.id()), Some(1_000));
    assert_eq!(
        market.token_balance(market.seller.id()),
        Some(BASE_SUPPLY - 1_000)
    );
    assert_eq!(market.escrow(order_id), None);
    assert_eq!(market.listing(order_id), None, "a sold-out listing is gone");
    // The seller receives the price, and the storage of the listing they paid for.
    let seller_gain = market.credit_balance(market.seller.id()) - seller_credits;
    assert!(
        seller_gain > 10_000,
        "expected the price and the listing's storage refund, got {seller_gain}"
    );
    market.assert_supply_balanced();
}

/// Two fills of one listing in one block, each asking for up to 700 of its 1,000: the second
/// reads what the first left in the block's transaction, not the committed listing, so the
/// first takes 700 and the second the 300 left, which closes the listing.
#[tokio::test]
async fn should_fill_a_listing_twice_in_one_block() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    let seller_credits = market.credit_balance(market.seller.id());

    let first = market.fill_ask(order_id, 1, 700, 7_000).await;
    let second = market.fill_ask(order_id, 1, 700, 7_000).await;
    let processing_result = market.process_in_one_block(&[&first, &second], &BlockInfo::default());
    let [StateTransitionExecutionResult::SuccessfulExecution { .. }, StateTransitionExecutionResult::SuccessfulExecution {
        fee_result: closing_fee,
        ..
    }] = processing_result.execution_results().as_slice()
    else {
        panic!(
            "expected both fills to execute: {:?}",
            processing_result.execution_results()
        );
    };
    let listing_refund = closing_fee
        .fee_refunds
        .calculate_refunds_amount_for_identity(market.seller.id())
        .expect("expected the closing fill to refund the seller's listing");

    assert_eq!(market.token_balance(market.buyer.id()), Some(1_000));
    assert_eq!(
        market.token_balance(market.seller.id()),
        Some(BASE_SUPPLY - 1_000)
    );
    assert_eq!(market.listing(order_id), None, "the second fill closed it");
    assert_eq!(market.escrow(order_id), None);
    // 700 and 300 base units at 10 credits each, and the listing's storage back.
    assert_eq!(
        market.credit_balance(market.seller.id()),
        seller_credits + 10_000 + listing_refund
    );
    market.assert_supply_balanced();
}

/// 1.5 credits per base unit: two fills of 3 cost 5 and 4, the 9 the 6 units are worth, as
/// each fill pays the change in the listing's rounded-up running total. The listing keeps one
/// unit open, so no storage refund mixes into the seller's balance.
#[tokio::test]
async fn should_charge_each_fill_the_change_in_the_running_total() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(7, 150_000_000).await;
    market.assert_executes(&place, &BlockInfo::default());
    let seller_credits = market.credit_balance(market.seller.id());

    let fill = market.fill_ask(order_id, 3, 3, 5).await;
    market.assert_executes(&fill, &BlockInfo::default());
    assert_eq!(
        market.credit_balance(market.seller.id()),
        seller_credits + 5
    );

    // The second half costs 4, so a limit of 4 is enough.
    let fill = market.fill_ask(order_id, 3, 3, 4).await;
    market.assert_executes(&fill, &BlockInfo::default());
    assert_eq!(
        market.credit_balance(market.seller.id()),
        seller_credits + 9
    );
    assert_eq!(market.token_balance(market.buyer.id()), Some(6));
    assert_eq!(market.escrow(order_id), Some(1));
}

/// 0.5 credits per base unit: of a listing of 3, the first unit costs 1 credit (its running
/// total, 0.5, rounds up to 1) and the second 0 (the total for 2 units is exactly 1). A fill
/// paying 0 credits, with a limit of 0, still takes its unit out of escrow, advances the buyer's
/// nonce and charges its fee; the seller's credits do not move. The listing keeps one unit open,
/// so no storage refund mixes into the seller's balance.
#[tokio::test]
async fn should_fill_a_unit_that_leaves_the_running_total_unchanged() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(3, 50_000_000).await;
    market.assert_executes(&place, &BlockInfo::default());
    let fill = market.fill_ask(order_id, 1, 1, 1).await;
    market.assert_executes(&fill, &BlockInfo::default());
    let seller_credits = market.credit_balance(market.seller.id());
    let buyer_credits = market.credit_balance(market.buyer.id());
    let buyer_nonce = market.contract_nonce(market.buyer.id());

    let fill = market.fill_ask(order_id, 1, 1, 0).await;
    let processing_result = market.process(&fill);
    let [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] =
        processing_result.execution_results().as_slice()
    else {
        panic!(
            "expected the fill to execute: {:?}",
            processing_result.execution_results()
        );
    };
    assert!(fee_result.processing_fee > 0);
    let refund = fee_result
        .fee_refunds
        .calculate_refunds_amount_for_identity(market.buyer.id())
        .unwrap_or_default();
    assert_eq!(
        market.credit_balance(market.buyer.id()) as i128,
        buyer_credits as i128 - fee_result.storage_fee as i128 - fee_result.processing_fee as i128
            + refund as i128,
        "the buyer pays the fee and nothing for the unit"
    );
    assert_eq!(market.credit_balance(market.seller.id()), seller_credits);
    assert_eq!(market.token_balance(market.buyer.id()), Some(2));
    assert_eq!(market.escrow(order_id), Some(1));
    assert_eq!(
        market.listing(order_id).map(|listing| listing.remaining),
        Some(1)
    );
    assert_ne!(market.contract_nonce(market.buyer.id()), buyer_nonce);
    market.assert_supply_balanced();
}

/// A listing of more base units than a signed 8-byte value holds is refused by the transition's
/// structure, by check_tx and in a block, before anything is charged, and nothing moves.
#[tokio::test]
async fn should_refuse_a_listing_amount_above_i64_max() {
    let mut market = tradeable_market();
    let seller_credits = market.credit_balance(market.seller.id());
    let (place, order_id) = market.place_ask(i64::MAX as u64 + 1, 1).await;
    assert_matches!(
        market.check_tx(&place).as_slice(),
        [ConsensusError::BasicError(
            BasicError::InvalidTokenAmountError(_)
        )]
    );
    assert_matches!(
        market.process(&place).execution_results().as_slice(),
        [StateTransitionExecutionResult::UnpaidConsensusError(
            ConsensusError::BasicError(BasicError::InvalidTokenAmountError(_))
        )]
    );
    assert_eq!(market.credit_balance(market.seller.id()), seller_credits);
    assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
    assert_eq!(market.listing(order_id), None);
}

/// Every integer of an order is a signed 8-byte value, but its `$revision` is stored as a
/// varint: the partial fill that takes a listing from revision 127 to 128 grows the `ask` by a
/// byte, which that fill's buyer pays for. The fills before it, and the ones after, add no
/// storage. The listing stays its seller's: when it closes, its storage is refunded to the
/// seller alone. The token keeps no transfer history, so a fill records nothing else and only
/// the `ask` can add storage.
#[tokio::test]
async fn should_charge_the_fill_that_widens_a_listings_revision() {
    let mut market = market_with(
        |token_configuration: &mut TokenConfiguration| {
            make_token_tradeable(token_configuration);
            token_configuration
                .keeps_history_mut()
                .set_keeps_transfer_history(false);
        },
        dash_to_credits!(1.0),
    );
    let (place, order_id) = market.place_ask(200, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    let mut fills_adding_storage = vec![];
    for fill_number in 1..=130u64 {
        let fill = market.fill_ask(order_id, 1, 1, 10).await;
        let processing_result = market.process(&fill);
        let [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] =
            processing_result.execution_results().as_slice()
        else {
            panic!(
                "expected fill {fill_number} to execute: {:?}",
                processing_result.execution_results()
            );
        };
        // The first fill also creates the buyer's token balance.
        if fill_number > 1 && fee_result.storage_fee > 0 {
            fills_adding_storage.push(fill_number);
        }
    }
    // The listing was created at revision 1, so fill 127 takes it to 128.
    assert_eq!(fills_adding_storage, vec![127]);
    assert_eq!(
        market.listing(order_id).map(|listing| listing.remaining),
        Some(70)
    );

    let cancel = market.cancel(order_id, false).await;
    let processing_result = market.process(&cancel);
    let [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] =
        processing_result.execution_results().as_slice()
    else {
        panic!("expected the cancel to execute");
    };
    assert!(
        fee_result
            .fee_refunds
            .calculate_refunds_amount_for_identity(market.seller.id())
            .is_some_and(|refund| refund > 0),
        "the seller gets the listing's storage back"
    );
    assert_eq!(
        fee_result
            .fee_refunds
            .calculate_refunds_amount_for_identity(market.buyer.id()),
        None,
        "the buyer who paid for the wider revision is not refunded: the listing is the seller's"
    );
}

#[tokio::test]
async fn should_return_the_tokens_of_a_cancelled_listing() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    let fill = market.fill_ask(order_id, 1, 250, 2_500).await;
    market.assert_executes(&fill, &BlockInfo::default());

    let cancel = market.cancel(order_id, false).await;
    market.assert_executes(&cancel, &BlockInfo::default());

    assert_eq!(
        market.token_balance(market.seller.id()),
        Some(BASE_SUPPLY - 250)
    );
    assert_eq!(market.escrow(order_id), None);
    assert_eq!(market.listing(order_id), None);
    market.assert_supply_balanced();
    assert_matches!(
        market.prove_and_verify(&cancel),
        StateTransitionProofResult::VerifiedDocuments(documents)
            if documents.len() == 1 && documents.get(&order_id) == Some(&None)
    );
}

/// What deriving a listing's id costs: a double SHA-256 over its 75-byte preimage (the token
/// id, the seller's id, "ask" and the nonce), 2 blocks hashed and the second SHA-256 a third.
fn listing_id_hash_fee() -> Credits {
    let hashing = &PlatformVersion::latest().fee_version.hashing;
    hashing.single_sha256_base + 3 * hashing.sha256_per_block
}

/// The placement's transformation derives the listing's id and charges the hash: for a token
/// outside a group it reads nothing else, so the hash is all it charges. A placement naming a
/// token the contract does not define is refused before the id is derived and charges nothing.
#[tokio::test]
async fn should_charge_a_listing_the_hash_of_its_id_where_it_is_derived() {
    let market = tradeable_market();
    let platform_version = PlatformVersion::latest();
    let contract = market
        .platform
        .drive
        .get_contract_with_fetch_info(
            market.contract.id().to_buffer(),
            false,
            None,
            platform_version,
        )
        .expect("expected to fetch the contract")
        .expect("expected the token's contract");
    let transform = |position: u16| {
        let transition = TokenPlaceAskTransitionV0 {
            base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                identity_contract_nonce: 2,
                token_contract_position: position,
                data_contract_id: market.contract.id(),
                token_id: Identifier::from(calculate_token_id(
                    market.contract.id().as_bytes(),
                    position,
                )),
                using_group_info: None,
            }),
            amount: 1_000,
            price: PRICE,
        };
        TokenPlaceAskTransitionActionV0::try_from_borrowed_token_place_ask_transition_with_contract_lookup(
            &market.platform.drive,
            market.seller.id(),
            &transition,
            false,
            None,
            &BlockInfo::default(),
            0,
            |_| Ok(Arc::clone(&contract)),
            platform_version,
        )
        .expect("expected the transformation to run")
    };

    let (placed, fee) = transform(0);
    assert!(placed.is_valid(), "{:?}", placed.errors);
    assert_eq!(fee.processing_fee, listing_id_hash_fee());

    let (refused, fee) = transform(1);
    assert_matches!(
        refused.errors.as_slice(),
        [ConsensusError::BasicError(
            BasicError::InvalidTokenPositionError(_)
        )]
    );
    assert_eq!(fee.processing_fee, 0, "the id was never derived");
}

/// A placement refused after its id is derived (a token that is not tradeable, refused by the
/// batch's advanced structure) pays for the hash on top of what one refused before the
/// derivation (a token the contract does not define) pays. A first refusal creates the seller's
/// nonce entry for the contract, so the two compared both update it.
#[tokio::test]
async fn should_charge_a_listing_refused_after_its_id_is_derived_the_hash() {
    let mut market = market_with(|_| {}, dash_to_credits!(1.0));
    let contract_id = market.contract.id();
    let mut refuse = async |market: &mut Market, position: u16| {
        let nonce = market.seller.take_nonce();
        let place = market.place_ask_naming(contract_id, position, nonce).await;
        let processing_result = market.process(&place);
        match processing_result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error, actual_fees, ..
            }] => (error.clone(), actual_fees.processing_fee),
            results => panic!("expected a paid refusal: {results:?}"),
        }
    };

    refuse(&mut market, 1).await;
    let (error, refused_before) = refuse(&mut market, 1).await;
    assert_matches!(
        error,
        ConsensusError::BasicError(BasicError::InvalidTokenPositionError(_))
    );
    let (error, refused_after) = refuse(&mut market, 0).await;
    assert_matches!(
        error,
        ConsensusError::StateError(StateError::TokenNotTradeableError(_))
    );
    assert_eq!(refused_after, refused_before + listing_id_hash_fee());
}

#[tokio::test]
async fn should_refuse_listing_a_token_that_is_not_tradeable() {
    let mut market = market_with(|_| {}, dash_to_credits!(1.0));
    let (place, order_id) = market.place_ask(1_000, PRICE).await;

    // The rule reads only the contract the action carries, so the mempool refuses it too.
    assert_matches!(
        market.check_tx(&place).as_slice(),
        [ConsensusError::StateError(
            StateError::TokenNotTradeableError(_)
        )]
    );

    let processing_result = market.process(&place);

    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: error @ ConsensusError::StateError(StateError::TokenNotTradeableError(inner)),
            ..
        }] if inner.token_id() == market.token_id && error.code() == 40750
    );
    assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
    assert_eq!(market.listing(order_id), None);
}

/// The contract owner (the seller) may change the token's conventions and freeze accounts.
fn make_token_tradeable_with_owner_conventions_and_freezes(
    token_configuration: &mut TokenConfiguration,
) {
    make_token_tradeable(token_configuration);
    let owner_rules = ChangeControlRules::V0(ChangeControlRulesV0 {
        authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
        admin_action_takers: AuthorizedActionTakers::NoOne,
        changing_authorized_action_takers_to_no_one_allowed: false,
        changing_admin_action_takers_to_no_one_allowed: false,
        self_changing_admin_action_takers_allowed: false,
    });
    token_configuration.set_conventions_change_rules(owner_rules.clone());
    token_configuration.set_freeze_rules(owner_rules);
}

/// A listing of less than the token's minimum fill would open holding less than a trade: it is
/// refused with `InvalidTokenOrderFillRangeError` (the minimum, then the amount), by check_tx
/// and in a block, and nothing moves into escrow. A listing of exactly the minimum is placed.
#[tokio::test]
async fn should_refuse_a_listing_of_less_than_the_tokens_minimum_fill() {
    let mut market = market_with_min_fill_100();
    let (listing, order_id) = market.place_ask(99, PRICE).await;

    assert_matches!(
        market.check_tx(&listing).as_slice(),
        [ConsensusError::BasicError(BasicError::InvalidTokenOrderFillRangeError(error))]
            if error.min() == 100 && error.max() == 99
    );
    assert_matches!(
        market.process(&listing).execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: error @ ConsensusError::BasicError(BasicError::InvalidTokenOrderFillRangeError(_)),
            ..
        }] if error.code() == 10463
    );
    assert_eq!(market.escrow(order_id), None);
    assert_eq!(market.listing(order_id), None);

    let (listing, order_id) = market.place_ask(100, PRICE).await;
    market.assert_executes(&listing, &BlockInfo::default());
    assert_eq!(market.escrow(order_id), Some(100));
}

/// The contract owner (the seller) may change the token's trade mode, and with it the minimum
/// fill.
fn make_token_tradeable_with_owner_trade_mode(token_configuration: &mut TokenConfiguration) {
    make_token_tradeable(token_configuration);
    token_configuration
        .as_v0_mut()
        .marketplace_rules
        .set_trade_mode_change_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
            admin_action_takers: AuthorizedActionTakers::NoOne,
            changing_authorized_action_takers_to_no_one_allowed: false,
            changing_admin_action_takers_to_no_one_allowed: false,
            self_changing_admin_action_takers_allowed: false,
        }));
}

/// Every fill reads the token's minimum fill as the token has it then: a listing of 1,000
/// placed at a minimum of 1 is, once the minimum is 600, no longer sold 500 at a time (500
/// would take less than 600, and leave less), but is still sold whole.
#[tokio::test]
async fn should_fill_open_listings_by_the_tokens_current_minimum_fill() {
    let mut market = market_with(
        make_token_tradeable_with_owner_trade_mode,
        dash_to_credits!(1.0),
    );
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    market.set_min_fill(600).await;

    let fill = market.fill_ask(order_id, 1, 500, 1_000_000).await;
    assert_matches!(
        market.process(&fill).execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenOrderFillAmountError(error)),
            ..
        }] if error.min_fill() == 600
    );
    assert_eq!(market.escrow(order_id), Some(1_000));

    let fill = market.fill_ask(order_id, 1, 1_000, 1_000_000).await;
    market.assert_executes(&fill, &BlockInfo::default());
    assert_eq!(market.token_balance(market.buyer.id()), Some(1_000));
    assert_eq!(market.listing(order_id), None);
}

/// A listing whose maker's account is frozen cannot be filled: the fill is refused with the
/// maker's `IdentityTokenAccountFrozenError` and nothing moves. The frozen maker can still
/// cancel it, and gets back what it holds in escrow.
#[tokio::test]
async fn should_refuse_filling_a_frozen_makers_listing_and_let_the_maker_cancel() {
    let mut market = market_with(
        make_token_tradeable_with_owner_conventions_and_freezes,
        dash_to_credits!(1.0),
    );
    market.transfer_to_buyer(5_000).await;
    let (place, order_id) = market.buyer_places_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    market.freeze_the_buyer().await;

    let fill = market.seller_fills_ask(order_id, 400).await;
    assert_matches!(
        market.process(&fill).execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::IdentityTokenAccountFrozenError(error)),
            ..
        }] if *error.identity_id() == market.buyer.id() && *error.token_id() == market.token_id
    );
    assert_eq!(market.escrow(order_id), Some(1_000));
    assert_eq!(market.token_balance(market.buyer.id()), Some(4_000));
    assert_eq!(
        market.token_balance(market.seller.id()),
        Some(BASE_SUPPLY - 5_000)
    );

    let cancel = market.cancel(order_id, true).await;
    market.assert_executes(&cancel, &BlockInfo::default());
    assert_eq!(market.escrow(order_id), None);
    assert_eq!(market.listing(order_id), None);
    assert_eq!(market.token_balance(market.buyer.id()), Some(5_000));
}

/// A buyer whose account is frozen cannot buy a listing unless the token allows transfers to
/// frozen balances: then the fill executes and the tokens land in the frozen balance.
#[tokio::test]
async fn should_refuse_a_frozen_buyers_fill_unless_the_token_allows_transfers_to_frozen_balances() {
    for allowed in [false, true] {
        let mut market = market_with(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable_with_owner_conventions_and_freezes(token_configuration);
                token_configuration.allow_transfer_to_frozen_balance(allowed);
            },
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        market.freeze_the_buyer().await;

        let fill = market.fill_ask(order_id, 1, 400, 4_000).await;
        let processing_result = market.process(&fill);
        if allowed {
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
            assert_eq!(market.token_balance(market.buyer.id()), Some(400));
            assert_eq!(market.escrow(order_id), Some(600));
        } else {
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::IdentityTokenAccountFrozenError(error)
                    ),
                    ..
                }] if *error.identity_id() == market.buyer.id()
            );
            assert_eq!(market.token_balance(market.buyer.id()), None);
            assert_eq!(market.escrow(order_id), Some(1_000));
        }
    }
}

#[tokio::test]
async fn should_refuse_listing_more_than_the_seller_holds() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(BASE_SUPPLY + 1, PRICE).await;
    let processing_result = market.process(&place);

    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(
                StateError::IdentityDoesNotHaveEnoughTokenBalanceError(_)
            ),
            ..
        }]
    );
    assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
    assert_eq!(market.listing(order_id), None);
}

/// What a listing is worth at the token's decimals is checked with the batch's advanced
/// structure, which knows the token: two whole tokens at `i64::MAX` credits each are refused by
/// check_tx, and in a block for a fee, and no token moves.
#[tokio::test]
async fn should_refuse_a_listing_worth_more_than_an_order_holds() {
    let mut market = market_with(
        |token_configuration: &mut TokenConfiguration| {
            make_token_tradeable(token_configuration);
            token_configuration.conventions_mut().set_decimals(0);
        },
        dash_to_credits!(1.0),
    );
    let seller_credits = market.credit_balance(market.seller.id());
    let (place, order_id) = market.place_ask(2, i64::MAX as u64).await;
    assert_matches!(
        market.check_tx(&place).as_slice(),
        [ConsensusError::BasicError(BasicError::InvalidTokenOrderValueError(error))]
            if error.amount() == 2 && error.decimals() == 0
    );
    let processing_result = market.process(&place);

    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: error @ ConsensusError::BasicError(BasicError::InvalidTokenOrderValueError(_)),
            ..
        }] if error.code() == 10465
    );
    assert!(market.credit_balance(market.seller.id()) < seller_credits);
    assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
    assert_eq!(market.listing(order_id), None);
}

#[tokio::test]
async fn should_refuse_filling_ones_own_listing() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    let fill = market.seller_fill_ask(order_id).await;
    let processing_result = market.process(&fill);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenOrderSelfFillError(_)),
            ..
        }]
    );
    assert_eq!(market.escrow(order_id), Some(1_000));
}

#[tokio::test]
async fn should_refuse_a_fill_above_the_buyers_price_limit() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    let fill = market.fill_ask(order_id, 1, 400, 3_999).await;
    let processing_result = market.process(&fill);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenOrderPriceLimitError(inner)),
            ..
        }] if inner.total() == 4_000 && inner.limit() == 3_999
    );
    assert_eq!(market.escrow(order_id), Some(1_000));
}

/// A listing of 1,000 of a token whose minimum fill is 100: a fill of 950 would leave 50 open,
/// so the fill takes 900 instead, which a buyer asking for at least 950 does not accept.
#[tokio::test]
async fn should_refuse_a_fill_the_minimum_fill_cannot_meet() {
    let mut market = market_with_min_fill_100();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    let fill = market.fill_ask(order_id, 950, 950, 1_000_000).await;
    let processing_result = market.process(&fill);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenOrderFillAmountError(_)),
            ..
        }]
    );

    // Accepting 900 is enough.
    let fill = market.fill_ask(order_id, 900, 950, 1_000_000).await;
    market.assert_executes(&fill, &BlockInfo::default());
    assert_eq!(market.token_balance(market.buyer.id()), Some(900));
    assert_eq!(market.escrow(order_id), Some(100));
}

#[tokio::test]
async fn should_refuse_filling_a_listing_that_does_not_exist() {
    let mut market = tradeable_market();
    let fill = market
        .fill_ask(Identifier::from([7; 32]), 1, 1_000, 1_000_000)
        .await;
    let processing_result = market.process(&fill);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenOrderNotFoundError(_)),
            ..
        }]
    );
}

#[tokio::test]
async fn should_refuse_cancelling_someone_elses_listing() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    let cancel = market.cancel(order_id, true).await;
    let processing_result = market.process(&cancel);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenOrderNotOwnedError(_)),
            ..
        }]
    );
    assert_eq!(market.escrow(order_id), Some(1_000));
}

#[tokio::test]
async fn should_refuse_a_fill_of_a_paused_token_but_still_cancel() {
    let mut market = market_with(make_token_tradeable_and_pausable, dash_to_credits!(1.0));
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    market.pause().await;

    let fill = market.fill_ask(order_id, 1, 1_000, 10_000).await;
    let processing_result = market.process(&fill);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::TokenIsPausedError(_)),
            ..
        }]
    );

    let cancel = market.cancel(order_id, false).await;
    market.assert_executes(&cancel, &BlockInfo::default());
    assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
}

/// The batch's balance check counts what a fill pays: a buyer whose credits cover the price but
/// not the fee, and one whose credits do not cover the price, are both refused before anything
/// is charged, and neither the buyer, the listing nor the buyer's nonce changes.
#[tokio::test]
async fn should_not_fill_a_listing_the_buyer_cannot_pay_for() {
    let mut market = market_with(make_token_tradeable, dash_to_credits!(0.0001));
    let buyer_credits = market.credit_balance(market.buyer.id());
    // 10,000,000 credits for the whole listing: the buyer's balance, short of the fee.
    let (place, at_balance) = market.place_ask(1_000, 1_000_000_000_000).await;
    market.assert_executes(&place, &BlockInfo::default());
    // 20,000,000 credits: twice the buyer's balance.
    let (place, above_balance) = market.place_ask(1_000, 2_000_000_000_000).await;
    market.assert_executes(&place, &BlockInfo::default());
    assert_eq!(buyer_credits, 10_000_000);
    let buyer_nonce = market.contract_nonce(market.buyer.id());

    for order_id in [at_balance, above_balance] {
        let fill = market.fill_ask(order_id, 1, 1_000, u64::MAX >> 1).await;
        let processing_result = market.process(&fill);
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_))
            )],
            "a fill the buyer cannot pay for is refused unpaid: {:?}",
            processing_result.execution_results()
        );
        assert_eq!(market.credit_balance(market.buyer.id()), buyer_credits);
        assert_eq!(market.contract_nonce(market.buyer.id()), buyer_nonce);
        assert_eq!(market.token_balance(market.buyer.id()), None);
        assert_eq!(market.escrow(order_id), Some(1_000));
        assert_eq!(
            market.listing(order_id).map(|listing| listing.remaining),
            Some(1_000)
        );
    }
}

/// A listing records the decimals its token had when it was placed and every fill prices it at
/// them. The token changes from 8 decimals to 2 between two fills: priced at 2, 100 base units
/// of the listing would cost 1,000,000,000 credits, and the buyer's limit of 1,000 would refuse
/// the fill; priced at the listing's 8, they cost 1,000.
#[tokio::test]
async fn should_keep_pricing_a_listing_at_the_decimals_it_was_placed_at() {
    let mut market = market_with(
        |token_configuration: &mut TokenConfiguration| {
            make_token_tradeable(token_configuration);
            token_configuration.set_conventions_change_rules(ChangeControlRules::V0(
                ChangeControlRulesV0 {
                    authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                    admin_action_takers: AuthorizedActionTakers::NoOne,
                    changing_authorized_action_takers_to_no_one_allowed: false,
                    changing_admin_action_takers_to_no_one_allowed: false,
                    self_changing_admin_action_takers_allowed: false,
                },
            ));
        },
        dash_to_credits!(1.0),
    );
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    assert_eq!(
        market.listing(order_id).map(|listing| listing.decimals),
        Some(8)
    );
    let seller_credits = market.credit_balance(market.seller.id());

    let fill = market.fill_ask(order_id, 100, 100, 1_000).await;
    market.assert_executes(&fill, &BlockInfo::default());
    assert_eq!(
        market.credit_balance(market.seller.id()),
        seller_credits + 1_000
    );

    market.set_decimals(2).await;
    let seller_credits = market.credit_balance(market.seller.id());

    let fill = market.fill_ask(order_id, 100, 100, 1_000).await;
    market.assert_executes(&fill, &BlockInfo::default());
    assert_eq!(
        market.credit_balance(market.seller.id()),
        seller_credits + 1_000,
        "the fill is priced at the listing's decimals"
    );
    assert_eq!(market.token_balance(market.buyer.id()), Some(200));
    let listing = market.listing(order_id).expect("expected the listing");
    assert_eq!((listing.remaining, listing.decimals), (800, 8));

    // A listing placed after the change records the new decimals.
    let (place, newer) = market.place_ask(10, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());
    assert_eq!(
        market.listing(newer).map(|listing| listing.decimals),
        Some(2)
    );
    market.assert_supply_balanced();
}

/// A listing naming a token its contract does not define is refused with the token base
/// rules' error, charged, in check_tx and in a block: a position past the contract's last
/// token, and a contract without tokens (DPNS).
#[tokio::test]
async fn should_refuse_a_listing_of_a_token_the_contract_does_not_define() {
    let mut market = tradeable_market();
    let contract_id = market.contract.id();
    let nonce = market.seller.take_nonce();
    let place = market.place_ask_naming(contract_id, 1, nonce).await;
    assert_matches!(
        market.check_tx(&place).as_slice(),
        [ConsensusError::BasicError(BasicError::InvalidTokenPositionError(error))]
            if error.invalid_token_position() == 1
    );
    let processing_result = market.process(&place);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidTokenPositionError(_)),
            ..
        }]
    );

    let dpns_id = SystemDataContract::DPNS.id();
    let place = market.place_ask_naming(dpns_id, 0, 1).await;
    assert_matches!(
        market.check_tx(&place).as_slice(),
        [ConsensusError::BasicError(
            BasicError::ContractHasNoTokensError(_)
        )]
    );
    let processing_result = market.process(&place);
    assert_matches!(
        processing_result.execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::ContractHasNoTokensError(_)),
            ..
        }]
    );
    assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
}

/// A fill naming a token its contract does not define is refused with the token base rules'
/// error before the listing is read, charged, in check_tx and in a block.
#[tokio::test]
async fn should_refuse_a_fill_of_a_token_the_contract_does_not_define() {
    let mut market = tradeable_market();
    let (place, order_id) = market.place_ask(1_000, PRICE).await;
    market.assert_executes(&place, &BlockInfo::default());

    let platform_version = PlatformVersion::latest();
    let nonce = market.buyer.take_nonce();
    let fill = BatchTransition::new_token_fill_ask_transition(
        Identifier::from(calculate_token_id(market.contract.id().as_bytes(), 1)),
        market.buyer.id(),
        market.contract.id(),
        1,
        order_id,
        1,
        1_000,
        u64::MAX >> 1,
        &market.buyer.key,
        nonce,
        0,
        &market.buyer.signer,
        platform_version,
        None,
    )
    .await
    .expect("expected to build the fill");
    assert_matches!(
        market.check_tx(&fill).as_slice(),
        [ConsensusError::BasicError(
            BasicError::InvalidTokenPositionError(_)
        )]
    );
    assert_matches!(
        market.process(&fill).execution_results().as_slice(),
        [StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(BasicError::InvalidTokenPositionError(_)),
            ..
        }]
    );
    assert_eq!(market.escrow(order_id), Some(1_000));
}

/// Offers: a buyer offers credits for an amount of a tradeable token (`PlaceBid`), which moves
/// what the offer is worth from their balance into escrow and records a `bid`; a holder sells
/// into it (`FillBid`), receiving credits out of the escrow; the buyer withdraws what is left
/// (`CancelOrder` with the `bid` side).
mod offers {
    use super::*;
    use dpp::fee::fee_result::FeeResult;
    use dpp::state_transition::batch_transition::token_place_bid_transition::v0::v0_methods::TokenPlaceBidTransitionV0Methods;
    use dpp::state_transition::batch_transition::token_place_bid_transition::v0::TokenPlaceBidTransitionV0;
    use drive::state_transition_action::batch::batched_transition::token_transition::token_place_bid_transition_action::TokenPlaceBidTransitionActionV0;

    impl Market {
        /// Executes `transition` and returns the fee its signer was charged.
        fn executes(&mut self, transition: &StateTransition) -> FeeResult {
            let processing_result = self.process(transition);
            match processing_result.execution_results().as_slice() {
                [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] => {
                    fee_result.clone()
                }
                other => panic!("expected the batch to execute: {other:?}"),
            }
        }

        /// An offer by the buyer, and its order id, with no limit on its escrow.
        pub(super) async fn place_bid(
            &mut self,
            amount: u64,
            price: Credits,
        ) -> (StateTransition, Identifier) {
            self.place_bid_with_limit(amount, price, Credits::MAX).await
        }

        /// An offer by the buyer whose escrow may be at most `max_total_price`, and its order id.
        async fn place_bid_with_limit(
            &mut self,
            amount: u64,
            price: Credits,
            max_total_price: Credits,
        ) -> (StateTransition, Identifier) {
            let platform_version = PlatformVersion::latest();
            let nonce = self.buyer.take_nonce();
            let order_id = TokenOrderSide::Bid.order_id(self.token_id, self.buyer.id(), nonce);
            let transition = BatchTransition::new_token_place_bid_transition(
                self.token_id,
                self.buyer.id(),
                self.contract.id(),
                0,
                amount,
                price,
                max_total_price,
                &self.buyer.key,
                nonce,
                0,
                &self.buyer.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to build the offer");
            (transition, order_id)
        }

        /// A sale into an offer, by the seller, or by the buyer into their own offer when
        /// `by_buyer`.
        pub(super) async fn fill_bid(
            &mut self,
            order_id: Identifier,
            min_amount: u64,
            max_amount: u64,
            min_total_received: Credits,
            by_buyer: bool,
        ) -> StateTransition {
            let platform_version = PlatformVersion::latest();
            let party = if by_buyer {
                &mut self.buyer
            } else {
                &mut self.seller
            };
            let nonce = party.take_nonce();
            BatchTransition::new_token_fill_bid_transition(
                self.token_id,
                party.id(),
                self.contract.id(),
                0,
                order_id,
                min_amount,
                max_amount,
                min_total_received,
                &party.key,
                nonce,
                0,
                &party.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to build the sale")
        }

        /// A cancel of an offer, by the buyer, or by the seller when `by_seller`.
        pub(super) async fn cancel_bid(
            &mut self,
            order_id: Identifier,
            by_seller: bool,
        ) -> StateTransition {
            let platform_version = PlatformVersion::latest();
            let party = if by_seller {
                &mut self.seller
            } else {
                &mut self.buyer
            };
            let nonce = party.take_nonce();
            BatchTransition::new_token_cancel_order_transition(
                self.token_id,
                party.id(),
                self.contract.id(),
                0,
                order_id,
                TokenOrderSide::Bid,
                &party.key,
                nonce,
                0,
                &party.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to build the cancel")
        }

        /// An offer by the buyer for the token at `position` of the contract `contract_id`,
        /// with the buyer's identity contract nonce `nonce` for that contract.
        async fn place_bid_naming(
            &mut self,
            contract_id: Identifier,
            position: u16,
            nonce: u64,
        ) -> StateTransition {
            let platform_version = PlatformVersion::latest();
            BatchTransition::new_token_place_bid_transition(
                Identifier::from(calculate_token_id(contract_id.as_bytes(), position)),
                self.buyer.id(),
                contract_id,
                position,
                1_000,
                PRICE,
                Credits::MAX,
                &self.buyer.key,
                nonce,
                0,
                &self.buyer.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to build the offer")
        }

        /// The seller, the contract owner, freezes `identity_id`'s token account.
        async fn freeze_account(&mut self, identity_id: Identifier) {
            let platform_version = PlatformVersion::latest();
            let nonce = self.seller.take_nonce();
            let freeze = BatchTransition::new_token_freeze_transition(
                self.token_id,
                self.seller.id(),
                self.contract.id(),
                0,
                identity_id,
                None,
                None,
                &self.seller.key,
                nonce,
                0,
                &self.seller.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to build the freeze");
            self.executes(&freeze);
        }

        pub(super) fn credit_escrow(&self, order_id: Identifier) -> Option<Credits> {
            self.platform
                .drive
                .fetch_credit_order_escrow(
                    order_id.to_buffer(),
                    None,
                    &mut vec![],
                    PlatformVersion::latest(),
                )
                .expect("expected to fetch the escrow")
        }

        pub(super) fn offer(&self, order_id: Identifier) -> Option<TokenOrder> {
            let platform_version = PlatformVersion::latest();
            let token_market_contract = self
                .platform
                .drive
                .token_market_contract_fetch_info(platform_version)
                .expect("expected the token market contract");
            let (document, _) = self
                .platform
                .drive
                .fetch_token_order_document(
                    &token_market_contract.contract,
                    TokenOrderSide::Bid,
                    order_id,
                    &BlockInfo::default().epoch,
                    None,
                    platform_version,
                )
                .expect("expected to fetch the offer");
            document.map(|document| {
                TokenOrder::from_document(&document, TokenOrderSide::Bid)
                    .expect("expected the offer to read as an order")
            })
        }
    }

    /// What `identity_id`'s balance changes by when it signs a transition charged `fee` and
    /// receives `received` credits: the credits less the fee, plus the storage it gets back.
    fn change_for(fee: &FeeResult, identity_id: Identifier, received: Credits) -> i128 {
        let refund = fee
            .fee_refunds
            .calculate_refunds_amount_for_identity(identity_id)
            .unwrap_or_default();
        received as i128 + refund as i128 - fee.storage_fee as i128 - fee.processing_fee as i128
    }

    fn change(before: Credits, after: Credits) -> i128 {
        after as i128 - before as i128
    }

    #[tokio::test]
    async fn should_hold_what_an_offer_is_worth_in_escrow_and_record_the_offer() {
        let mut market = market_with_min_fill_100();
        let buyer_credits = market.credit_balance(market.buyer.id());
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        let fee = market.executes(&place);

        // 1,000 base units at 10 credits each.
        assert_eq!(market.credit_escrow(order_id), Some(10_000));
        assert_eq!(
            change(buyer_credits, market.credit_balance(market.buyer.id())),
            change_for(&fee, market.buyer.id(), 0) - 10_000,
            "the buyer pays the escrow and the fee"
        );
        let offer = market.offer(order_id).expect("expected the offer");
        assert_eq!(
            offer,
            TokenOrder {
                id: order_id,
                side: TokenOrderSide::Bid,
                maker_id: market.buyer.id(),
                token_id: market.token_id,
                price: PRICE,
                amount: 1_000,
                remaining: 1_000,
                escrow: 10_000,
                decimals: 8,
            }
        );

        let StateTransitionProofResult::VerifiedDocuments(documents) =
            market.prove_and_verify(&place)
        else {
            panic!("expected the offer's document to be proved");
        };
        let document = documents
            .get(&order_id)
            .and_then(Option::as_ref)
            .expect("expected the proof to hold the offer");
        assert_eq!(
            TokenOrder::from_document(document, TokenOrderSide::Bid).expect("expected an order"),
            offer
        );
    }

    /// An offer's `bid` still proves its placement after a sale into it: the order id is the
    /// transition's alone, and the document holds its terms with less open and the escrow less
    /// what was paid. An offer filled entirely is gone: its `orderPlaced` record proves it then.
    #[tokio::test]
    async fn should_prove_an_offer_after_it_is_partly_filled() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        let sale = market.fill_bid(order_id, 1, 400, 4_000, false).await;
        market.executes(&sale);

        let StateTransitionProofResult::VerifiedDocuments(documents) =
            market.prove_and_verify(&place)
        else {
            panic!("expected the offer's document to be proved");
        };
        let order = TokenOrder::from_document(
            documents
                .get(&order_id)
                .and_then(Option::as_ref)
                .expect("expected the proof to hold the offer"),
            TokenOrderSide::Bid,
        )
        .expect("expected an order");
        assert_eq!(
            (order.amount, order.remaining, order.escrow),
            (1_000, 600, 6_000)
        );

        let sale = market.fill_bid(order_id, 1, 600, 1, false).await;
        market.executes(&sale);
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedTokenActionWithDocument(document)
                if document.properties().get("orderId")
                    == Some(&dpp::platform_value::Value::Identifier(order_id.to_buffer()))
        );
    }

    #[tokio::test]
    async fn should_sell_into_part_of_an_offer_and_then_the_rest() {
        let mut market = market_with_min_fill_100();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        let seller_credits = market.credit_balance(market.seller.id());
        let buyer_credits = market.credit_balance(market.buyer.id());

        // 400 base units at 10 credits each, out of the escrow.
        let sale = market.fill_bid(order_id, 1, 400, 4_000, false).await;
        let fee = market.executes(&sale);

        assert_eq!(market.token_balance(market.buyer.id()), Some(400));
        assert_eq!(
            market.token_balance(market.seller.id()),
            Some(BASE_SUPPLY - 400)
        );
        assert_eq!(market.credit_escrow(order_id), Some(6_000));
        let offer = market.offer(order_id).expect("expected the offer");
        assert_eq!((offer.remaining, offer.escrow), (600, 6_000));
        assert_eq!(
            change(seller_credits, market.credit_balance(market.seller.id())),
            change_for(&fee, market.seller.id(), 4_000),
            "the seller receives the price and pays the fee"
        );
        assert_eq!(
            market.credit_balance(market.buyer.id()),
            buyer_credits,
            "the buyer paid with the escrow"
        );
        market.assert_supply_balanced();
        assert_matches!(
            market.prove_and_verify(&sale),
            StateTransitionProofResult::VerifiedTokenBalance(seller_id, balance)
                if seller_id == market.seller.id() && balance == BASE_SUPPLY - 400
        );

        // A sale may offer more than is still wanted: it takes what is left.
        let seller_credits = market.credit_balance(market.seller.id());
        let sale = market.fill_bid(order_id, 1, 10_000, 1, false).await;
        let fee = market.executes(&sale);

        assert_eq!(market.token_balance(market.buyer.id()), Some(1_000));
        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(market.offer(order_id), None, "a filled offer is gone");
        assert_eq!(
            change(seller_credits, market.credit_balance(market.seller.id())),
            change_for(&fee, market.seller.id(), 6_000)
        );
        // The buyer gets the offer's storage back, and nothing is left in its escrow.
        assert_eq!(
            change(buyer_credits, market.credit_balance(market.buyer.id())),
            fee.fee_refunds
                .calculate_refunds_amount_for_identity(market.buyer.id())
                .unwrap_or_default() as i128
        );
        market.assert_supply_balanced();
    }

    /// 1.5 credits per base unit: an offer for 7 holds 11 (10.5 rounded up). Sales of 3, 3 and
    /// 1 are paid 4, 5 and 1, the change in the offer's running total rounded down, and the 1
    /// credit the rounding left goes back to the buyer when the offer closes.
    #[tokio::test]
    async fn should_pay_each_sale_the_change_in_the_running_total_and_return_the_rest() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(7, 150_000_000).await;
        market.executes(&place);
        assert_eq!(market.credit_escrow(order_id), Some(11));
        let buyer_credits = market.credit_balance(market.buyer.id());

        let mut escrows = vec![];
        for (amount, paid) in [(3, 4), (3, 5)] {
            let seller_credits = market.credit_balance(market.seller.id());
            let sale = market.fill_bid(order_id, amount, amount, paid, false).await;
            let fee = market.executes(&sale);
            assert_eq!(
                change(seller_credits, market.credit_balance(market.seller.id())),
                change_for(&fee, market.seller.id(), paid)
            );
            escrows.push(market.credit_escrow(order_id));
        }
        assert_eq!(escrows, vec![Some(7), Some(2)]);

        let seller_credits = market.credit_balance(market.seller.id());
        let sale = market.fill_bid(order_id, 1, 1, 1, false).await;
        let fee = market.executes(&sale);
        assert_eq!(
            change(seller_credits, market.credit_balance(market.seller.id())),
            change_for(&fee, market.seller.id(), 1)
        );
        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(
            change(buyer_credits, market.credit_balance(market.buyer.id())),
            1 + fee
                .fee_refunds
                .calculate_refunds_amount_for_identity(market.buyer.id())
                .unwrap_or_default() as i128,
            "the buyer gets back the credit the rounding left, and the offer's storage"
        );
        assert_eq!(market.token_balance(market.buyer.id()), Some(7));
    }

    /// Two sales into one offer in one block, each offering up to 5 of the 7 it wants at 1.5
    /// credits per base unit: the second reads the offer the first left in the block's
    /// transaction, so the first sells 5 for 7 (7.5 rounded down) and the second the 2 left for
    /// 3, the change in the running total. That closes the offer, and the 1 credit the rounding
    /// left in its 11-credit escrow goes back to the buyer with the offer's storage.
    #[tokio::test]
    async fn should_sell_into_an_offer_twice_in_one_block() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(7, 150_000_000).await;
        market.executes(&place);
        assert_eq!(market.credit_escrow(order_id), Some(11));
        let seller_credits = market.credit_balance(market.seller.id());
        let buyer_credits = market.credit_balance(market.buyer.id());

        let first = market.fill_bid(order_id, 1, 5, 7, false).await;
        let second = market.fill_bid(order_id, 1, 5, 3, false).await;
        let processing_result =
            market.process_in_one_block(&[&first, &second], &BlockInfo::default());
        let [StateTransitionExecutionResult::SuccessfulExecution {
            fee_result: first_fee,
            ..
        }, StateTransitionExecutionResult::SuccessfulExecution {
            fee_result: second_fee,
            ..
        }] = processing_result.execution_results().as_slice()
        else {
            panic!(
                "expected both sales to execute: {:?}",
                processing_result.execution_results()
            );
        };

        assert_eq!(market.token_balance(market.buyer.id()), Some(7));
        assert_eq!(
            market.token_balance(market.seller.id()),
            Some(BASE_SUPPLY - 7)
        );
        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(market.offer(order_id), None, "the second sale closed it");
        assert_eq!(
            change(seller_credits, market.credit_balance(market.seller.id())),
            change_for(first_fee, market.seller.id(), 7)
                + change_for(second_fee, market.seller.id(), 3),
            "the seller is paid 7 and then 3, less each sale's fee"
        );
        let buyer_refund = [first_fee, second_fee]
            .iter()
            .map(|fee| {
                fee.fee_refunds
                    .calculate_refunds_amount_for_identity(market.buyer.id())
                    .unwrap_or_default()
            })
            .sum::<Credits>();
        assert!(
            buyer_refund > 0,
            "the closing sale refunds the offer's storage"
        );
        assert_eq!(
            change(buyer_credits, market.credit_balance(market.buyer.id())),
            1 + buyer_refund as i128,
            "the buyer gets back the credit the rounding left, and the offer's storage"
        );
        market.assert_supply_balanced();
    }

    /// Placing an offer derives its id as a listing does, over as many bytes ("bid" for
    /// "ask"), and charges the hash in the transformation; for a token outside a group that is
    /// all the transformation charges.
    #[tokio::test]
    async fn should_charge_an_offer_the_hash_of_its_id_where_it_is_derived() {
        let market = tradeable_market();
        let platform_version = PlatformVersion::latest();
        let contract = market
            .platform
            .drive
            .get_contract_with_fetch_info(
                market.contract.id().to_buffer(),
                false,
                None,
                platform_version,
            )
            .expect("expected to fetch the contract")
            .expect("expected the token's contract");
        let transition = TokenPlaceBidTransitionV0 {
            base: TokenBaseTransition::V0(TokenBaseTransitionV0 {
                identity_contract_nonce: 2,
                token_contract_position: 0,
                data_contract_id: market.contract.id(),
                token_id: market.token_id,
                using_group_info: None,
            }),
            amount: 1_000,
            price: PRICE,
            max_total_price: Credits::MAX,
        };
        let (placed, fee) =
            TokenPlaceBidTransitionActionV0::try_from_borrowed_token_place_bid_transition_with_contract_lookup(
                &market.platform.drive,
                market.buyer.id(),
                &transition,
                false,
                None,
                &BlockInfo::default(),
                0,
                |_| Ok(Arc::clone(&contract)),
                platform_version,
            )
            .expect("expected the transformation to run");
        assert!(placed.is_valid(), "{:?}", placed.errors);
        assert_eq!(fee.processing_fee, listing_id_hash_fee());
    }

    #[tokio::test]
    async fn should_return_the_escrow_of_a_cancelled_offer() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        let sale = market.fill_bid(order_id, 1, 250, 2_500, false).await;
        market.executes(&sale);
        let buyer_credits = market.credit_balance(market.buyer.id());

        let cancel = market.cancel_bid(order_id, false).await;
        let fee = market.executes(&cancel);

        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(market.offer(order_id), None);
        assert_eq!(
            change(buyer_credits, market.credit_balance(market.buyer.id())),
            change_for(&fee, market.buyer.id(), 7_500),
            "the buyer gets back what the escrow still held"
        );
        assert_eq!(market.token_balance(market.buyer.id()), Some(250));
        assert_matches!(
            market.prove_and_verify(&cancel),
            StateTransitionProofResult::VerifiedDocuments(documents)
                if documents.len() == 1 && documents.get(&order_id) == Some(&None)
        );
    }

    #[tokio::test]
    async fn should_refuse_an_offer_for_a_token_that_is_not_tradeable() {
        let mut market = market_with(|_| {}, dash_to_credits!(1.0));
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        assert_matches!(
            market.check_tx(&place).as_slice(),
            [ConsensusError::StateError(
                StateError::TokenNotTradeableError(_)
            )]
        );
        assert_matches!(
            market.process(&place).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::TokenNotTradeableError(_)),
                ..
            }]
        );
        assert_eq!(market.credit_escrow(order_id), None);
    }

    #[tokio::test]
    async fn should_refuse_an_offer_worth_more_than_an_order_holds() {
        let mut market = market_with(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable(token_configuration);
                token_configuration.conventions_mut().set_decimals(0);
            },
            dash_to_credits!(1.0),
        );
        // Two whole tokens at i64::MAX credits each: refused when the offer's escrow is worked
        // out at the token's decimals, by check_tx and, for a fee, in a block.
        let buyer_credits = market.credit_balance(market.buyer.id());
        let (place, order_id) = market.place_bid(2, i64::MAX as u64).await;
        assert_matches!(
            market.check_tx(&place).as_slice(),
            [ConsensusError::BasicError(BasicError::InvalidTokenOrderValueError(error))]
                if error.amount() == 2 && error.decimals() == 0
        );
        assert_matches!(
            market.process(&place).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: error @ ConsensusError::BasicError(BasicError::InvalidTokenOrderValueError(_)),
                ..
            }] if error.code() == 10465
        );
        assert!(market.credit_balance(market.buyer.id()) < buyer_credits);
        assert_eq!(market.credit_escrow(order_id), None);
    }

    /// The batch's balance check counts an offer's escrow: a buyer whose credits cover the
    /// escrow but not the fee, and one whose credits do not cover the escrow, are both refused
    /// before anything is charged, and neither the buyer's credits nor their nonce changes.
    #[tokio::test]
    async fn should_not_place_an_offer_the_buyer_cannot_pay_for() {
        let mut market = market_with(make_token_tradeable, dash_to_credits!(0.0001));
        let buyer_credits = market.credit_balance(market.buyer.id());
        assert_eq!(buyer_credits, 10_000_000);
        let buyer_nonce = market.contract_nonce(market.buyer.id());

        // 1,000 base units at 10,000 credits each: an escrow of 10,000,000 credits, the buyer's
        // balance, short of the fee; then twice that, short of the escrow itself.
        for price in [1_000_000_000_000, 2_000_000_000_000] {
            let (place, order_id) = market.place_bid(1_000, price).await;
            let processing_result = market.process(&place);
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_))
                )],
                "an offer the buyer cannot pay for is refused unpaid: {:?}",
                processing_result.execution_results()
            );
            assert_eq!(market.credit_balance(market.buyer.id()), buyer_credits);
            assert_eq!(market.contract_nonce(market.buyer.id()), buyer_nonce);
            assert_eq!(market.credit_escrow(order_id), None);
            assert_eq!(market.offer(order_id), None);
        }
    }

    /// An offer records the decimals its token had when it was placed: its escrow was worked
    /// out at them and every sale into it is paid at them. The token changes from 8 decimals to
    /// 2 after a partial sale: paid at 2, 100 base units would take 1,000,000,000 credits out of
    /// an escrow of 9,000; paid at the offer's 8 they take 1,000, and the rest of the offer sells
    /// for exactly what is left in escrow.
    #[tokio::test]
    async fn should_keep_paying_an_offer_at_the_decimals_it_was_placed_at() {
        let mut market = market_with(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable(token_configuration);
                token_configuration.set_conventions_change_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                        admin_action_takers: AuthorizedActionTakers::NoOne,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            },
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        assert_eq!(market.credit_escrow(order_id), Some(10_000));

        let seller_credits = market.credit_balance(market.seller.id());
        let sale = market.fill_bid(order_id, 100, 100, 1_000, false).await;
        let fee = market.executes(&sale);
        assert_eq!(
            change(seller_credits, market.credit_balance(market.seller.id())),
            change_for(&fee, market.seller.id(), 1_000)
        );

        market.set_decimals(2).await;

        let seller_credits = market.credit_balance(market.seller.id());
        let sale = market.fill_bid(order_id, 100, 100, 1_000, false).await;
        let fee = market.executes(&sale);
        assert_eq!(
            change(seller_credits, market.credit_balance(market.seller.id())),
            change_for(&fee, market.seller.id(), 1_000),
            "the sale is paid at the offer's decimals"
        );
        let offer = market.offer(order_id).expect("expected the offer");
        assert_eq!(
            (offer.remaining, offer.escrow, offer.decimals),
            (800, 8_000, 8)
        );

        let seller_credits = market.credit_balance(market.seller.id());
        let sale = market.fill_bid(order_id, 800, 800, 8_000, false).await;
        let fee = market.executes(&sale);
        assert_eq!(
            change(seller_credits, market.credit_balance(market.seller.id())),
            change_for(&fee, market.seller.id(), 8_000)
        );
        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(market.offer(order_id), None);
        assert_eq!(market.token_balance(market.buyer.id()), Some(1_000));
        market.assert_supply_balanced();

        // An offer placed after the change records the new decimals and holds what it is worth
        // at them: 10 base units at 1,000,000,000 credits per 100.
        let (place, newer) = market.place_bid(10, PRICE).await;
        market.executes(&place);
        let newer = market.offer(newer).expect("expected the offer");
        assert_eq!((newer.decimals, newer.escrow), (2, 100_000_000));
    }

    /// An offer, and a sale into one, naming a token its contract does not define is refused
    /// with the token base rules' error, charged, in check_tx and in a block: a position past
    /// the contract's last token, and a contract without tokens (DPNS).
    #[tokio::test]
    async fn should_refuse_an_offer_or_sale_of_a_token_the_contract_does_not_define() {
        let mut market = tradeable_market();
        let contract_id = market.contract.id();
        let nonce = market.buyer.take_nonce();
        let place = market.place_bid_naming(contract_id, 1, nonce).await;
        assert_matches!(
            market.check_tx(&place).as_slice(),
            [ConsensusError::BasicError(BasicError::InvalidTokenPositionError(error))]
                if error.invalid_token_position() == 1
        );
        assert_matches!(
            market.process(&place).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::InvalidTokenPositionError(_)),
                ..
            }]
        );

        let place = market
            .place_bid_naming(SystemDataContract::DPNS.id(), 0, 1)
            .await;
        assert_matches!(
            market.check_tx(&place).as_slice(),
            [ConsensusError::BasicError(
                BasicError::ContractHasNoTokensError(_)
            )]
        );
        assert_matches!(
            market.process(&place).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::ContractHasNoTokensError(_)),
                ..
            }]
        );

        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        let platform_version = PlatformVersion::latest();
        let nonce = market.seller.take_nonce();
        let sale = BatchTransition::new_token_fill_bid_transition(
            Identifier::from(calculate_token_id(contract_id.as_bytes(), 1)),
            market.seller.id(),
            contract_id,
            1,
            order_id,
            1,
            1_000,
            1,
            &market.seller.key,
            nonce,
            0,
            &market.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the sale");
        assert_matches!(
            market.check_tx(&sale).as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidTokenPositionError(_)
            )]
        );
        assert_matches!(
            market.process(&sale).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::InvalidTokenPositionError(_)),
                ..
            }]
        );
        assert_eq!(market.credit_escrow(order_id), Some(10_000));
        assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
    }

    /// An offer names no decimals: its escrow is what it is worth at the token's decimals when it
    /// executes, bounded by the `max_total_price` the buyer signs. 1,000 base units at
    /// 1,000,000,000 credits per whole token hold 10,000 credits at 8 decimals and 100,000,000 at
    /// 4. The buyer signs while the token has 8, bounding the escrow at 10,000; the identity
    /// controlling the token's conventions (the contract owner) changes them to 4 before the
    /// offer executes. The offer is refused, paid, by check_tx and in a block with
    /// `TokenOrderPriceLimitError` naming the 100,000,000 it would hold, nothing is escrowed and
    /// the buyer keeps all but the fee.
    #[tokio::test]
    async fn should_refuse_an_offer_whose_escrow_at_the_tokens_decimals_passes_its_limit() {
        let mut market = market_with(
            make_token_tradeable_with_owner_conventions_and_freezes,
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market
            .place_bid_with_limit(1_000, 1_000_000_000, 10_000)
            .await;

        market.set_decimals(4).await;

        let balance_before = market.credit_balance(market.buyer.id());
        assert_matches!(
            market.check_tx(&place).as_slice(),
            [ConsensusError::StateError(StateError::TokenOrderPriceLimitError(error))]
                if error.order_id() == order_id
                    && error.total() == 100_000_000
                    && error.limit() == 10_000
        );
        let processing_result = market.process(&place);
        let fee = match processing_result.execution_results().as_slice() {
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::TokenOrderPriceLimitError(error)),
                actual_fees,
                ..
            }] if error.order_id() == order_id
                && error.total() == 100_000_000
                && error.limit() == 10_000 =>
            {
                actual_fees.total_base_fee()
            }
            results => panic!("expected the offer refused past its limit: {results:?}"),
        };
        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(market.offer(order_id), None);
        assert_eq!(
            market.credit_balance(market.buyer.id()),
            balance_before - fee
        );
    }

    /// The proof of an executed offer does not prove the same offer re-signed with a limit below
    /// the escrow it took: the node would have refused that one. 1,000 base units at `PRICE`
    /// hold 10,000 credits; a claim with the limit at 10,000 verifies, one at 9,999 does not.
    /// The one at 10,000 was never executed, which is why an offer's proof only authenticates
    /// the state it affects (`checked_result` asserts `AffectedState`).
    #[tokio::test]
    async fn should_not_prove_an_offer_whose_signed_limit_is_below_its_escrow() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        assert_eq!(market.credit_escrow(order_id), Some(10_000));
        let with_limit = |max_total_price: Credits| {
            let StateTransition::Batch(BatchTransition::V1(mut batch)) = place.clone() else {
                panic!("expected a batch of token transitions");
            };
            let BatchedTransition::Token(TokenTransition::PlaceBid(place_bid)) =
                &mut batch.transitions[0]
            else {
                panic!("expected an offer");
            };
            place_bid.set_max_total_price(max_total_price);
            StateTransition::Batch(BatchTransition::V1(batch))
        };
        let contract = market.contract.clone();
        assert_matches!(
            market.verify_proof_of_as(&place, &with_limit(10_000), &contract),
            Ok(StateTransitionProofResult::VerifiedDocuments(documents))
                if documents.get(&order_id).is_some_and(Option::is_some)
        );
        assert_matches!(
            market.verify_proof_of_as(&place, &with_limit(9_999), &contract),
            Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
        );
    }

    /// A limit the escrow at the token's decimals when the offer executes fits places the offer
    /// at those decimals: signed at 8 with room for 100,000,000 credits, the offer is placed at 4
    /// and holds exactly that.
    #[tokio::test]
    async fn should_place_an_offer_at_the_tokens_decimals_when_it_executes_within_its_limit() {
        let mut market = market_with(
            make_token_tradeable_with_owner_conventions_and_freezes,
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market
            .place_bid_with_limit(1_000, 1_000_000_000, 100_000_000)
            .await;

        market.set_decimals(4).await;

        market.executes(&place);
        assert_eq!(market.credit_escrow(order_id), Some(100_000_000));
        let offer = market.offer(order_id).expect("expected the offer");
        assert_eq!(offer.decimals, 4);
        assert_eq!(offer.escrow, 100_000_000);
    }

    /// An offer of less than the token's minimum fill is refused, as a listing is.
    #[tokio::test]
    async fn should_refuse_an_offer_of_less_than_the_tokens_minimum_fill() {
        let mut market = market_with_min_fill_100();
        let (place, order_id) = market.place_bid(99, PRICE).await;
        assert_matches!(
            market.process(&place).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::InvalidTokenOrderFillRangeError(error)),
                ..
            }] if error.min() == 100 && error.max() == 99
        );
        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(market.offer(order_id), None);
    }

    /// The genuine proof of an executed offer does not verify the same request re-signed naming
    /// another position of a two-token contract, or another contract, with the same token id.
    #[tokio::test]
    async fn should_not_prove_an_offer_whose_token_id_its_contract_and_position_do_not_derive() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        let mut two_tokens = market.contract.clone();
        let token = market
            .contract
            .expected_token_configuration(0)
            .expect("expected the token")
            .clone();
        two_tokens.add_token(1, token);

        for claimed in [
            with_base(&place, |base| base.set_token_contract_position(1)),
            with_base(&place, |base| {
                base.set_data_contract_id(Identifier::from([9; 32]))
            }),
        ] {
            assert_matches!(
                market.verify_proof_of_as(&place, &claimed, &two_tokens),
                Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
            );
        }
        assert_matches!(
            market.verify_proof_of_as(&place, &place, &two_tokens),
            Ok(StateTransitionProofResult::VerifiedDocuments(documents))
                if documents.get(&order_id).is_some_and(Option::is_some)
        );
    }

    /// An offer that executed, re-sent with group information and otherwise the same, is
    /// refused rather than proved by its `bid`: a placement is never a group action.
    #[tokio::test]
    async fn should_not_prove_an_offer_carrying_group_information() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);

        assert_matches!(
            market.prove_and_try_verify(&with_group_info(&place)),
            Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
        );
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedDocuments(documents)
                if documents.get(&order_id).is_some_and(Option::is_some)
        );
    }

    /// A sale into an offer moves the seller's tokens to the offer's maker. The seller, who
    /// signs, must not be frozen, whatever the token allows; the maker, who receives, may be
    /// frozen only when the token allows transfers to frozen balances. A refused sale names the
    /// frozen participant and moves nothing.
    #[tokio::test]
    async fn should_apply_each_frozen_account_rule_to_its_side_of_a_sale() {
        for allowed in [false, true] {
            // A frozen maker (the buyer).
            let mut market = market_with(
                |token_configuration: &mut TokenConfiguration| {
                    make_token_tradeable_with_owner_conventions_and_freezes(token_configuration);
                    token_configuration.allow_transfer_to_frozen_balance(allowed);
                },
                dash_to_credits!(1.0),
            );
            let (place, order_id) = market.place_bid(1_000, PRICE).await;
            market.executes(&place);
            market.freeze_account(market.buyer.id()).await;
            let sale = market.fill_bid(order_id, 1, 400, 1, false).await;
            let processing_result = market.process(&sale);
            if allowed {
                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );
                assert_eq!(market.token_balance(market.buyer.id()), Some(400));
                assert_eq!(market.credit_escrow(order_id), Some(6_000));
            } else {
                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::IdentityTokenAccountFrozenError(error)
                        ),
                        ..
                    }] if *error.identity_id() == market.buyer.id()
                );
                assert_eq!(market.token_balance(market.buyer.id()), None);
                assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
                assert_eq!(market.credit_escrow(order_id), Some(10_000));
            }

            // A frozen seller, refused either way.
            let mut market = market_with(
                |token_configuration: &mut TokenConfiguration| {
                    make_token_tradeable_with_owner_conventions_and_freezes(token_configuration);
                    token_configuration.allow_transfer_to_frozen_balance(allowed);
                },
                dash_to_credits!(1.0),
            );
            let (place, order_id) = market.place_bid(1_000, PRICE).await;
            market.executes(&place);
            market.freeze_account(market.seller.id()).await;
            let sale = market.fill_bid(order_id, 1, 400, 1, false).await;
            assert_matches!(
                market.process(&sale).execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::IdentityTokenAccountFrozenError(error)
                    ),
                    ..
                }] if *error.identity_id() == market.seller.id()
            );
            assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
            assert_eq!(market.token_balance(market.buyer.id()), None);
            assert_eq!(market.credit_escrow(order_id), Some(10_000));
        }
    }

    /// A frozen buyer can still cancel its offer and get back what it holds in escrow.
    #[tokio::test]
    async fn should_let_a_frozen_buyer_cancel_its_offer() {
        let mut market = market_with(
            make_token_tradeable_with_owner_conventions_and_freezes,
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        market.freeze_account(market.buyer.id()).await;
        let buyer_credits = market.credit_balance(market.buyer.id());

        let cancel = market.cancel_bid(order_id, false).await;
        let fee = market.executes(&cancel);
        assert_eq!(market.credit_escrow(order_id), None);
        assert_eq!(market.offer(order_id), None);
        assert_eq!(
            change(buyer_credits, market.credit_balance(market.buyer.id())),
            change_for(&fee, market.buyer.id(), 10_000)
        );
    }

    #[tokio::test]
    async fn should_refuse_selling_into_ones_own_offer() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);

        let sale = market.fill_bid(order_id, 1, 1_000, 1, true).await;
        assert_matches!(
            market.process(&sale).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::TokenOrderSelfFillError(_)),
                ..
            }]
        );
        assert_eq!(market.credit_escrow(order_id), Some(10_000));
    }

    #[tokio::test]
    async fn should_refuse_a_sale_paid_below_the_sellers_minimum() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);

        let sale = market.fill_bid(order_id, 1, 400, 4_001, false).await;
        assert_matches!(
            market.process(&sale).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::TokenOrderPriceLimitError(inner)),
                ..
            }] if inner.total() == 4_000 && inner.limit() == 4_001
        );
        assert_eq!(market.credit_escrow(order_id), Some(10_000));
    }

    #[tokio::test]
    async fn should_refuse_selling_more_than_the_seller_holds() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(BASE_SUPPLY + 1, PRICE).await;
        market.executes(&place);

        let sale = market
            .fill_bid(order_id, BASE_SUPPLY + 1, BASE_SUPPLY + 1, 1, false)
            .await;
        assert_matches!(
            market.process(&sale).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::IdentityDoesNotHaveEnoughTokenBalanceError(_)
                ),
                ..
            }]
        );
        assert_eq!(market.token_balance(market.seller.id()), Some(BASE_SUPPLY));
    }

    #[tokio::test]
    async fn should_refuse_cancelling_someone_elses_offer() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);

        let cancel = market.cancel_bid(order_id, true).await;
        assert_matches!(
            market.process(&cancel).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::TokenOrderNotOwnedError(_)),
                ..
            }]
        );
        assert_eq!(market.credit_escrow(order_id), Some(10_000));
    }

    #[tokio::test]
    async fn should_refuse_a_sale_of_a_paused_token_but_still_cancel() {
        let mut market = market_with(make_token_tradeable_and_pausable, dash_to_credits!(1.0));
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.executes(&place);
        market.pause().await;

        let sale = market.fill_bid(order_id, 1, 1_000, 1, false).await;
        assert_matches!(
            market.process(&sale).execution_results().as_slice(),
            [StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::StateError(StateError::TokenIsPausedError(_)),
                ..
            }]
        );

        let cancel = market.cancel_bid(order_id, false).await;
        market.executes(&cancel);
        assert_eq!(market.credit_escrow(order_id), None);
    }
}

/// The marketplace's events, recorded in the token history contract (v3) for a token that keeps
/// transfer history, as its transfers are.
mod history {
    use super::*;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
    use dpp::data_contract::associated_token::token_keeps_history_rules::accessors::v0::{
        TokenKeepsHistoryRulesV0Getters, TokenKeepsHistoryRulesV0Setters,
    };
    use dpp::document::DocumentV0Getters;
    use dpp::platform_value::Value;
    use dpp::state_transition::batch_transition::token_place_bid_transition::v0::v0_methods::TokenPlaceBidTransitionV0Methods;
    use drive::query::DriveDocumentQuery;
    use drive::query::SingleDocumentDriveQuery;

    impl Market {
        /// Every document of `document_type_name` in the token history contract.
        pub(super) fn history(&self, document_type_name: &str) -> Vec<Document> {
            let platform_version = PlatformVersion::latest();
            let token_history_contract = self
                .platform
                .drive
                .cache
                .system_data_contracts
                .load_token_history(platform_version)
                .expect("expected the token history contract");
            let document_type = token_history_contract
                .document_type_for_name(document_type_name)
                .expect("expected the token history contract v3 to have the type");
            let query =
                DriveDocumentQuery::all_items_query(&token_history_contract, document_type, None);
            self.platform
                .drive
                .query_documents(
                    query,
                    None,
                    false,
                    None,
                    Some(platform_version.protocol_version),
                )
                .expect("expected to query the token history")
                .documents_owned()
        }
    }

    fn property(document: &Document, name: &str) -> Value {
        document
            .properties()
            .get(name)
            .cloned()
            .unwrap_or_else(|| panic!("expected the history document to have {name}"))
    }

    #[tokio::test]
    async fn should_record_a_listing_its_fill_and_its_cancel() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let fill = market.fill_ask(order_id, 1, 400, 4_000).await;
        market.assert_executes(&fill, &BlockInfo::default());
        let cancel = market.cancel(order_id, false).await;
        market.assert_executes(&cancel, &BlockInfo::default());

        let placed = market.history("orderPlaced");
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].owner_id(), market.seller.id());
        assert_eq!(
            property(&placed[0], "tokenId"),
            Value::Identifier(market.token_id.to_buffer())
        );
        assert_eq!(
            property(&placed[0], "orderId"),
            Value::Identifier(order_id.to_buffer())
        );
        assert_eq!(
            property(&placed[0], "side").to_integer::<u8>().ok(),
            Some(0)
        );
        assert_eq!(
            property(&placed[0], "amount").to_integer::<u64>().ok(),
            Some(1_000)
        );
        assert_eq!(
            property(&placed[0], "price").to_integer::<u64>().ok(),
            Some(PRICE)
        );
        assert!(!placed[0].properties().contains_key("minFill"));
        assert_eq!(
            property(&placed[0], "decimals").to_integer::<u8>().ok(),
            Some(8)
        );

        let filled = market.history("orderFilled");
        assert_eq!(filled.len(), 1);
        assert_eq!(filled[0].owner_id(), market.buyer.id());
        assert_eq!(
            property(&filled[0], "makerId"),
            Value::Identifier(market.seller.id().to_buffer())
        );
        assert_eq!(
            property(&filled[0], "amount").to_integer::<u64>().ok(),
            Some(400)
        );
        assert_eq!(
            property(&filled[0], "credits").to_integer::<u64>().ok(),
            Some(4_000)
        );
        assert_eq!(
            property(&filled[0], "decimals").to_integer::<u8>().ok(),
            Some(8)
        );

        let cancelled = market.history("orderCancelled");
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].owner_id(), market.seller.id());
        assert_eq!(
            property(&cancelled[0], "orderId"),
            Value::Identifier(order_id.to_buffer())
        );
    }

    #[tokio::test]
    async fn should_record_an_offer_and_a_sale_into_it_on_the_bid_side() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let sale = market.fill_bid(order_id, 1, 1_000, 1, false).await;
        market.assert_executes(&sale, &BlockInfo::default());

        let placed = market.history("orderPlaced");
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].owner_id(), market.buyer.id());
        assert_eq!(
            property(&placed[0], "side").to_integer::<u8>().ok(),
            Some(1)
        );

        let filled = market.history("orderFilled");
        assert_eq!(filled.len(), 1);
        assert_eq!(filled[0].owner_id(), market.seller.id());
        assert_eq!(
            property(&filled[0], "makerId"),
            Value::Identifier(market.buyer.id().to_buffer())
        );
        assert_eq!(
            property(&filled[0], "credits").to_integer::<u64>().ok(),
            Some(10_000)
        );
    }

    /// A cancelled offer is recorded on the bid side, owned by the buyer who cancelled it; the
    /// cancel releases the offer's credit escrow rather than tokens.
    #[tokio::test]
    async fn should_record_the_cancel_of_an_offer_on_the_bid_side() {
        let mut market = tradeable_market();
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let cancel = market.cancel_bid(order_id, false).await;
        market.assert_executes(&cancel, &BlockInfo::default());

        let cancelled = market.history("orderCancelled");
        assert_eq!(cancelled.len(), 1);
        assert_eq!(cancelled[0].owner_id(), market.buyer.id());
        assert_eq!(
            property(&cancelled[0], "tokenId"),
            Value::Identifier(market.token_id.to_buffer())
        );
        assert_eq!(
            property(&cancelled[0], "orderId"),
            Value::Identifier(order_id.to_buffer())
        );
        assert_eq!(
            property(&cancelled[0], "side").to_integer::<u8>().ok(),
            Some(1)
        );
    }

    /// A closed order's placement is proved by its `orderPlaced` record, which holds every term
    /// of the placement. A placement with the same signer and nonce but another price has the
    /// same order id and record id, and does not verify against that proof, on either side.
    #[tokio::test]
    async fn should_not_prove_a_closed_order_for_other_terms() {
        let mut market = tradeable_market();

        let nonce = market.seller.nonce;
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let fill = market.fill_ask(order_id, 1, 1_000, 10_000).await;
        market.assert_executes(&fill, &BlockInfo::default());
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedTokenActionWithDocument(_)
        );
        let next = market.seller.nonce;
        market.seller.nonce = nonce;
        let (other, other_id) = market.place_ask(1_000, PRICE + 1).await;
        market.seller.nonce = next;
        assert_eq!(other_id, order_id);
        assert!(matches!(
            market.prove_and_try_verify(&other),
            Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
        ));

        let nonce = market.buyer.nonce;
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let sale = market.fill_bid(order_id, 1, 1_000, 1, false).await;
        market.assert_executes(&sale, &BlockInfo::default());
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedTokenActionWithDocument(_)
        );
        let next = market.buyer.nonce;
        market.buyer.nonce = nonce;
        let (other, other_id) = market.place_bid(1_000, PRICE + 1).await;
        market.buyer.nonce = next;
        assert_eq!(other_id, order_id);
        assert!(matches!(
            market.prove_and_try_verify(&other),
            Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
        ));
    }

    /// A closed offer is proved by its `orderPlaced` record, whose decimals priced the escrow
    /// it took: that escrow is at most the buyer's signed limit, so the record of an offer that
    /// took 10,000 credits proves the placement signed with a limit of 10,000 and not one
    /// re-signed with 9,999, which the node would have refused. The token's decimals change to
    /// 9 after the offer closes, which would price it at 1,000: the limit is checked at the
    /// record's decimals, not at the token's as the client holds it now.
    #[tokio::test]
    async fn should_not_prove_a_closed_offer_whose_signed_limit_is_below_its_escrow() {
        let mut market = market_with(
            make_token_tradeable_with_owner_conventions_and_freezes,
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let sale = market.fill_bid(order_id, 1, 1_000, 1, false).await;
        market.assert_executes(&sale, &BlockInfo::default());
        market.set_decimals(9).await;
        market.refresh_contract();
        assert_eq!(
            market
                .contract
                .tokens()
                .get(&0)
                .expect("expected the token")
                .conventions()
                .decimals(),
            9
        );
        let with_limit = |max_total_price: Credits| {
            let StateTransition::Batch(BatchTransition::V1(mut batch)) = place.clone() else {
                panic!("expected a batch of token transitions");
            };
            let BatchedTransition::Token(TokenTransition::PlaceBid(place_bid)) =
                &mut batch.transitions[0]
            else {
                panic!("expected an offer");
            };
            place_bid.set_max_total_price(max_total_price);
            StateTransition::Batch(BatchTransition::V1(batch))
        };
        let contract = market.contract.clone();
        assert_matches!(
            market.verify_proof_of_as(&place, &with_limit(10_000), &contract),
            Ok(StateTransitionProofResult::VerifiedTokenActionWithDocument(
                _
            ))
        );
        assert_matches!(
            market.verify_proof_of_as(&place, &with_limit(9_999), &contract),
            Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
        );
    }

    /// A closed order's `orderPlaced` record holds the decimals the token had when the order
    /// was placed, which the transition does not name: after the token's decimals change, the
    /// placement is still proved, by a client holding the token's contract as it is now.
    #[tokio::test]
    async fn should_prove_a_closed_order_after_the_tokens_decimals_change() {
        let mut market = market_with(
            make_token_tradeable_with_owner_conventions_and_freezes,
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let fill = market.fill_ask(order_id, 1, 1_000, 10_000).await;
        market.assert_executes(&fill, &BlockInfo::default());

        market.set_decimals(2).await;
        market.refresh_contract();

        let placed = market.history("orderPlaced");
        assert_eq!(
            property(&placed[0], "decimals").to_integer::<u8>().ok(),
            Some(8)
        );
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedTokenActionWithDocument(_)
        );
    }

    /// A placement is never a group action. A placement carrying group action information,
    /// with every other term of one that executed, is refused rather than proved, while its
    /// order is open and once it has closed (where a group action's evidence could otherwise
    /// stand in for the missing placement record), on either side.
    #[tokio::test]
    async fn should_not_prove_a_placement_carrying_group_information() {
        let mut market = tradeable_market();
        let refused = |market: &Market, transition: &StateTransition| {
            assert_matches!(
                market.prove_and_try_verify(&with_group_info(transition)),
                Err(DriveError::Proof(ProofError::UnexpectedResultProof(_)))
            );
        };

        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        refused(&market, &place);
        let fill = market.fill_ask(order_id, 1, 1_000, 10_000).await;
        market.assert_executes(&fill, &BlockInfo::default());
        refused(&market, &place);
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedTokenActionWithDocument(_)
        );

        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        refused(&market, &place);
        let sale = market.fill_bid(order_id, 1, 1_000, 1, false).await;
        market.assert_executes(&sale, &BlockInfo::default());
        refused(&market, &place);
    }

    /// An open order of a token that keeps transfer history is proved by its document and its
    /// `orderPlaced` record together: a proof of the document alone, without the record, is
    /// refused, for a listing and an offer, while the node's proof of both verifies.
    #[tokio::test]
    async fn should_not_prove_an_open_order_without_its_placement_record() {
        let platform_version = PlatformVersion::latest();
        let mut market = tradeable_market();
        let (place_ask, ask_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place_ask, &BlockInfo::default());
        let (place_bid, bid_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place_bid, &BlockInfo::default());
        let token_market_contract_id = market
            .platform
            .drive
            .token_market_contract_fetch_info(platform_version)
            .expect("expected the token market contract")
            .contract
            .id();

        for (transition, side, order_id) in [
            (&place_ask, TokenOrderSide::Ask, ask_id),
            (&place_bid, TokenOrderSide::Bid, bid_id),
        ] {
            let path_query = SingleDocumentDriveQuery::latest_not_contested(
                token_market_contract_id.to_buffer(),
                side.document_type_name().to_string(),
                false,
                order_id.to_buffer(),
            )
            .construct_path_query(platform_version)
            .expect("expected the order's path query");
            let order_only = market
                .platform
                .drive
                .grove
                .get_proved_path_query(
                    &path_query,
                    None,
                    None,
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("expected a proof of the order alone");
            let contract = Arc::new(market.contract.clone());
            let lookup = |_id: &Identifier| Ok(Some(Arc::clone(&contract)));
            let result = Drive::verify_state_transition_was_executed_with_proof(
                transition,
                &BlockInfo::default(),
                order_only.as_slice(),
                &lookup,
                platform_version,
            );
            // GroveDB refuses it: the proof holds nothing for the record's query.
            assert!(
                result.is_err(),
                "{side:?}: a proof without the placement record: {result:?}"
            );
            assert_matches!(
                market.prove_and_verify(transition),
                StateTransitionProofResult::VerifiedDocuments(documents)
                    if documents.get(&order_id).is_some_and(Option::is_some)
            );
        }
    }

    /// A token can reach more decimals than a contract may declare (16) through a conventions
    /// update, up to the 255 a `u8` holds, and the history records its orders at that scale: a
    /// listing placed and filled at 200 decimals writes both records, the fill paying the one
    /// credit the listing is worth. The records satisfy the token history contract's v3 schemas
    /// too: the history writes them without checking them, so the schemas' decimals bounds and
    /// the records the history builds are kept apart.
    #[tokio::test]
    async fn should_record_the_orders_of_a_token_past_16_decimals() {
        let mut market = market_with(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable(token_configuration);
                token_configuration.set_conventions_change_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                        admin_action_takers: AuthorizedActionTakers::NoOne,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            },
            dash_to_credits!(1.0),
        );
        market.set_decimals(200).await;
        market.refresh_contract();
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let fill = market.fill_ask(order_id, 1, 1_000, 10).await;
        market.assert_executes(&fill, &BlockInfo::default());

        let placed = market.history("orderPlaced");
        assert_eq!(placed.len(), 1);
        assert_eq!(
            property(&placed[0], "decimals").to_integer::<u8>().ok(),
            Some(200)
        );
        let filled = market.history("orderFilled");
        assert_eq!(filled.len(), 1);
        assert_eq!(
            property(&filled[0], "decimals").to_integer::<u8>().ok(),
            Some(200)
        );
        assert_eq!(
            property(&filled[0], "credits").to_integer::<u64>().ok(),
            Some(1)
        );

        let platform_version = PlatformVersion::latest();
        let token_history_contract = market
            .platform
            .drive
            .cache
            .system_data_contracts
            .load_token_history(platform_version)
            .expect("expected the token history contract");
        for (name, record) in [("orderPlaced", &placed[0]), ("orderFilled", &filled[0])] {
            let validation = token_history_contract
                .validate_document(name, record, platform_version)
                .expect("expected to validate the record");
            assert!(
                validation.is_valid(),
                "{name}: the record at 200 decimals fails its schema: {:?}",
                validation.errors
            );
        }
    }

    /// The history keeps an order's price scale: a listing placed at 8 decimals and filled after
    /// the token changes to 2 records 8 on its placement and its fill, and its placement is
    /// still proved once it has closed, against the contract at either scale.
    #[tokio::test]
    async fn should_record_the_decimals_an_order_was_placed_at() {
        let mut market = market_with(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable(token_configuration);
                token_configuration.set_conventions_change_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                        admin_action_takers: AuthorizedActionTakers::NoOne,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            },
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        market.set_decimals(2).await;
        let fill = market.fill_ask(order_id, 1, 1_000, 10_000).await;
        market.assert_executes(&fill, &BlockInfo::default());

        let placed = market.history("orderPlaced");
        assert_eq!(placed.len(), 1);
        assert_eq!(
            property(&placed[0], "decimals").to_integer::<u8>().ok(),
            Some(8)
        );
        let filled = market.history("orderFilled");
        assert_eq!(filled.len(), 1);
        assert_eq!(
            property(&filled[0], "decimals").to_integer::<u8>().ok(),
            Some(8)
        );
        assert_eq!(
            property(&filled[0], "credits").to_integer::<u64>().ok(),
            Some(10_000)
        );
        // A client still holding the contract at 8 decimals, and one that fetched it again at 2,
        // both confirm the closed placement.
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedTokenActionWithDocument(_)
        );
        market.refresh_contract();
        assert_eq!(
            market
                .contract
                .expected_token_configuration(0)
                .expect("expected the token")
                .conventions()
                .decimals(),
            2
        );
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedTokenActionWithDocument(_)
        );
    }

    /// A closed order of a token that keeps no transfer history leaves nothing that proves its
    /// placement: the verification refuses rather than take the order's absence for it. An
    /// order still open is proved by its document, history or not.
    #[tokio::test]
    async fn should_not_prove_a_closed_order_of_a_token_without_history() {
        let mut market = market_with(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable(token_configuration);
                token_configuration
                    .keeps_history_mut()
                    .set_keeps_transfer_history(false);
            },
            dash_to_credits!(1.0),
        );
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        assert_matches!(
            market.prove_and_verify(&place),
            StateTransitionProofResult::VerifiedDocuments(documents)
                if documents.get(&order_id).is_some_and(Option::is_some)
        );
        let fill = market.fill_ask(order_id, 1, 1_000, 10_000).await;
        market.assert_executes(&fill, &BlockInfo::default());
        assert_matches!(
            market.prove_and_try_verify(&place),
            Err(DriveError::Proof(ProofError::IncorrectProof(_)))
        );
    }

    #[tokio::test]
    async fn should_record_nothing_for_a_token_that_keeps_no_transfer_history() {
        let mut market = market_with(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable(token_configuration);
                token_configuration
                    .keeps_history_mut()
                    .set_keeps_transfer_history(false);
            },
            dash_to_credits!(1.0),
        );
        assert!(!market
            .contract
            .expected_token_configuration(0)
            .expect("expected the token")
            .keeps_history()
            .keeps_transfer_history());
        let (place, order_id) = market.place_ask(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let fill = market.fill_ask(order_id, 1, 400, 4_000).await;
        market.assert_executes(&fill, &BlockInfo::default());
        let cancel = market.cancel(order_id, false).await;
        market.assert_executes(&cancel, &BlockInfo::default());

        // The bid side: an offer, a sale into it and the cancel of another.
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let sale = market.fill_bid(order_id, 1, 1_000, 1, false).await;
        market.assert_executes(&sale, &BlockInfo::default());
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        let cancel = market.cancel_bid(order_id, false).await;
        market.assert_executes(&cancel, &BlockInfo::default());

        assert!(market.history("orderPlaced").is_empty());
        assert!(market.history("orderFilled").is_empty());
        assert!(market.history("orderCancelled").is_empty());
    }
}

/// A frozen identity's open listings hold its tokens in escrow, out of its balance's reach: from
/// protocol version 17 a `TokenDestroyFrozenFunds` destroys what they hold with the balance,
/// at most `max_frozen_listings_destroyed_per_transition` of them, oldest first.
mod frozen {
    use super::*;
    use dpp::document::DocumentV0Getters;
    use dpp::fee::fee_result::FeeResult;
    use dpp::group::action_event::GroupActionEvent;
    use dpp::group::group_action::GroupActionAccessors;
    use dpp::state_transition::batch_transition::TokenDestroyFrozenFundsTransition;
    use dpp::tokens::token_event::TokenEvent;
    use drive::drive::RootTree;
    use drive::util::test_helpers::subtree_paths;
    use std::collections::BTreeSet;

    /// The contract owner (the seller) may freeze an account and destroy its frozen funds.
    fn make_token_tradeable_and_freezable(token_configuration: &mut TokenConfiguration) {
        make_token_tradeable(token_configuration);
        let owner_rules = ChangeControlRules::V0(ChangeControlRulesV0 {
            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
            admin_action_takers: AuthorizedActionTakers::NoOne,
            changing_authorized_action_takers_to_no_one_allowed: false,
            changing_admin_action_takers_to_no_one_allowed: false,
            self_changing_admin_action_takers_allowed: false,
        });
        token_configuration.set_freeze_rules(owner_rules.clone());
        token_configuration.set_destroy_frozen_funds_rules(owner_rules);
    }

    impl Market {
        /// A listing by the buyer at block time `time_ms`, and its order id.
        async fn buyer_lists(&mut self, amount: u64, time_ms: u64) -> Identifier {
            let (place, order_id) = self.buyer_places_ask(amount, PRICE).await;
            self.assert_executes(&place, &at_time(time_ms));
            order_id
        }

        /// The seller destroys the buyer's frozen funds.
        async fn destroy_buyers_frozen_funds(&mut self) {
            self.destroy_buyers_frozen_funds_charged().await;
        }

        fn supply(&self) -> u64 {
            self.platform
                .drive
                .fetch_token_total_supply(
                    self.token_id.to_buffer(),
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected to fetch the supply")
                .expect("expected the token to have a supply")
        }
    }

    /// The fee a processed batch charged its signer, which must have executed.
    fn charged(processing_result: &StateTransitionsProcessingResult) -> FeeResult {
        match processing_result.execution_results().as_slice() {
            [StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. }] => {
                fee_result.clone()
            }
            other => panic!("expected the batch to execute: {other:?}"),
        }
    }

    impl Market {
        /// Every tree and item under the token market contract's `ask` document type: its
        /// documents and their index entries, by path.
        fn ask_trees(&self) -> BTreeSet<Vec<Vec<u8>>> {
            subtree_paths(
                &self.platform.drive,
                vec![
                    vec![RootTree::DataContractDocuments as u8],
                    SystemDataContract::TokenMarket.id().to_vec(),
                    vec![1u8],
                    TokenOrderSide::Ask.document_type_name().as_bytes().to_vec(),
                ],
                PlatformVersion::latest(),
            )
        }

        /// The seller destroys the buyer's frozen funds, and the fee it was charged.
        async fn destroy_buyers_frozen_funds_charged(&mut self) -> FeeResult {
            let platform_version = PlatformVersion::latest();
            let nonce = self.seller.take_nonce();
            let destroy = BatchTransition::new_token_destroy_frozen_funds_transition(
                self.token_id,
                self.seller.id(),
                self.contract.id(),
                0,
                self.buyer.id(),
                None,
                None,
                &self.seller.key,
                nonce,
                0,
                &self.seller.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected to build the destroy");
            charged(&self.process_at(&destroy, &at_time(1_000_000)))
        }
    }

    /// Two listings at one price placed in one block share their `ask` index trees: the price
    /// bucket of `book` and `depth`, the `$createdAt` bucket of `book`, and the owner and token
    /// buckets of `byOwner`. A destroy deletes both in one batch: each delete is built against
    /// the other, so the trees they shared are removed. The `ask` trees left are the ones
    /// cancelling the two listings one by one leaves, and the frozen owner gets back at least
    /// the storage those cancels refund (the destroy also shrinks the balance it burns to 0, where
    /// a cancel grows it).
    #[tokio::test]
    async fn should_remove_and_refund_the_index_trees_destroyed_listings_shared() {
        let mut destroyed = market_with(make_token_tradeable_and_freezable, dash_to_credits!(1.0));
        destroyed.transfer_to_buyer(10_000).await;
        destroyed.buyer_lists(3_000, 1).await;
        destroyed.buyer_lists(2_000, 1).await;
        let trees_with_listings = destroyed.ask_trees();
        destroyed.freeze_the_buyer().await;
        let fee = destroyed.destroy_buyers_frozen_funds_charged().await;
        let destroy_refund = fee
            .fee_refunds
            .calculate_refunds_amount_for_identity(destroyed.buyer.id())
            .unwrap_or_default();

        let mut cancelled = market_with(make_token_tradeable_and_freezable, dash_to_credits!(1.0));
        cancelled.transfer_to_buyer(10_000).await;
        let first = cancelled.buyer_lists(3_000, 1).await;
        let second = cancelled.buyer_lists(2_000, 1).await;
        assert_eq!(cancelled.ask_trees(), trees_with_listings);
        let mut cancel_refunds = 0;
        for order_id in [first, second] {
            let cancel = cancelled.cancel(order_id, true).await;
            let fee = charged(&cancelled.process(&cancel));
            cancel_refunds += fee
                .fee_refunds
                .calculate_refunds_amount_for_identity(cancelled.buyer.id())
                .unwrap_or_default();
        }

        let trees_left = destroyed.ask_trees();
        assert_eq!(trees_left, cancelled.ask_trees());
        assert!(
            trees_left.len() < trees_with_listings.len(),
            "the shared trees are removed: {} left of {}",
            trees_left.len(),
            trees_with_listings.len()
        );
        assert!(
            cancel_refunds > 0,
            "the cancellation control must refund the listing owner's storage"
        );
        assert!(
            destroy_refund >= cancel_refunds,
            "the destroy refunds {destroy_refund}, the cancels {cancel_refunds}"
        );
    }

    /// A listing partly sold before its maker is frozen: the destroy takes what is still in
    /// escrow (`remaining`), not what was listed. 3,000 listed and 1,000 sold leave 2,000 in
    /// escrow; with 5,000 in the balance the destroy lowers the supply by 7,000 and records
    /// 7,000, and the seller keeps the 1,000 it bought.
    #[tokio::test]
    async fn should_destroy_what_is_left_of_a_partly_filled_listing() {
        let mut market = market_with(make_token_tradeable_and_freezable, dash_to_credits!(1.0));
        market.transfer_to_buyer(8_000).await;
        let order_id = market.buyer_lists(3_000, 1).await;
        let fill = market.seller_fills_ask(order_id, 1_000).await;
        market.assert_executes(&fill, &BlockInfo::default());
        assert_eq!(market.escrow(order_id), Some(2_000));
        assert_eq!(market.token_balance(market.buyer.id()), Some(5_000));
        let seller_balance = market
            .token_balance(market.seller.id())
            .expect("expected the seller's balance");
        let supply = market.supply();
        market.freeze_the_buyer().await;

        market.destroy_buyers_frozen_funds().await;

        assert_eq!(market.token_balance(market.buyer.id()), Some(0));
        assert_eq!(market.escrow(order_id), None);
        assert_eq!(market.listing(order_id), None, "the listing is deleted");
        assert_eq!(market.supply(), supply - 7_000);
        assert_eq!(
            market.token_balance(market.seller.id()),
            Some(seller_balance),
            "the seller keeps what it bought"
        );
        market.assert_supply_balanced();

        let destroyed = market.history("destroyFrozenFunds");
        assert_eq!(destroyed.len(), 1);
        assert_eq!(
            destroyed[0]
                .properties()
                .get("destroyedAmount")
                .and_then(|amount| amount.to_integer::<u64>().ok()),
            Some(7_000),
            "the record counts the balance and what is left in escrow"
        );
    }

    #[tokio::test]
    async fn should_destroy_a_frozen_identitys_listings_with_its_balance() {
        let mut market = market_with(make_token_tradeable_and_freezable, dash_to_credits!(1.0));
        market.transfer_to_buyer(10_000).await;
        let first = market.buyer_lists(3_000, 1).await;
        let second = market.buyer_lists(2_000, 2).await;
        assert_eq!(market.token_balance(market.buyer.id()), Some(5_000));
        market.freeze_the_buyer().await;

        market.destroy_buyers_frozen_funds().await;

        assert_eq!(market.token_balance(market.buyer.id()), Some(0));
        for order_id in [first, second] {
            assert_eq!(market.escrow(order_id), None);
            assert_eq!(market.listing(order_id), None, "the listing is deleted");
        }
        assert_eq!(market.supply(), BASE_SUPPLY - 10_000);
        market.assert_supply_balanced();

        let destroyed = market.history("destroyFrozenFunds");
        assert_eq!(destroyed.len(), 1);
        assert_eq!(
            destroyed[0]
                .properties()
                .get("destroyedAmount")
                .and_then(|amount| amount.to_integer::<u64>().ok()),
            Some(10_000),
            "the record counts the balance and the escrow"
        );
    }

    /// The destroy reads only the frozen identity's listings of the destroyed token: a listing
    /// of that token by another holder, and the frozen identity's own listing of another token,
    /// keep their documents and their escrow, and the other token's supply does not move.
    #[tokio::test]
    async fn should_leave_other_owners_listings_and_other_tokens_listings() {
        let platform_version = PlatformVersion::latest();
        let mut market = market_with(make_token_tradeable_and_freezable, dash_to_credits!(1.0));
        market.transfer_to_buyer(10_000).await;
        let frozen_listing = market.buyer_lists(3_000, 1).await;

        // Another holder's listing of the same token.
        let (place, sellers_listing) = market.place_ask(500, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());

        // The frozen identity's listing of another token, of a contract it owns.
        let (other_contract, other_token) = create_token_contract_with_owner_identity(
            &mut market.platform,
            market.buyer.id(),
            Some(make_token_tradeable_and_freezable),
            None,
            None,
            None,
            platform_version,
        );
        let other_nonce = 1;
        let other_listing =
            TokenOrderSide::Ask.order_id(other_token, market.buyer.id(), other_nonce);
        let place = BatchTransition::new_token_place_ask_transition(
            other_token,
            market.buyer.id(),
            other_contract.id(),
            0,
            400,
            PRICE,
            &market.buyer.key,
            other_nonce,
            0,
            &market.buyer.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the listing of the other token");
        market.assert_executes(&place, &BlockInfo::default());
        let other_escrow = |market: &Market| {
            market
                .platform
                .drive
                .fetch_token_order_escrow(
                    other_token.to_buffer(),
                    other_listing.to_buffer(),
                    None,
                    &mut vec![],
                    platform_version,
                )
                .expect("expected to fetch the escrow")
        };
        let other_supply = |market: &Market| {
            market
                .platform
                .drive
                .fetch_token_total_supply(other_token.to_buffer(), None, platform_version)
                .expect("expected to fetch the supply")
        };
        let other_supply_before = other_supply(&market);
        assert_eq!(other_escrow(&market), Some(400));

        market.freeze_the_buyer().await;
        market.destroy_buyers_frozen_funds().await;

        assert_eq!(
            market.listing(frozen_listing),
            None,
            "the frozen listing is destroyed"
        );
        assert_eq!(market.escrow(frozen_listing), None);
        assert_eq!(market.supply(), BASE_SUPPLY - 10_000);

        assert!(
            market.listing(sellers_listing).is_some(),
            "another holder's listing of the token stays"
        );
        assert_eq!(market.escrow(sellers_listing), Some(500));

        let token_market_contract = market
            .platform
            .drive
            .token_market_contract_fetch_info(platform_version)
            .expect("expected the token market contract");
        let (document, _) = market
            .platform
            .drive
            .fetch_token_order_document(
                &token_market_contract.contract,
                TokenOrderSide::Ask,
                other_listing,
                &BlockInfo::default().epoch,
                None,
                platform_version,
            )
            .expect("expected to fetch the listing of the other token");
        assert!(
            document.is_some(),
            "the frozen identity's listing of another token stays"
        );
        assert_eq!(other_escrow(&market), Some(400));
        assert_eq!(other_supply(&market), other_supply_before);
        market.assert_supply_balanced();
    }

    #[tokio::test]
    async fn should_destroy_the_oldest_listings_up_to_the_limit_per_transition() {
        let limit = PlatformVersion::latest()
            .system_limits
            .max_frozen_listings_destroyed_per_transition
            .expect("expected the limit at the latest version") as u64;
        let mut market = market_with(make_token_tradeable_and_freezable, dash_to_credits!(1.0));
        market.transfer_to_buyer(10 * (limit + 1)).await;
        let mut listings = vec![];
        for time_ms in 1..=limit + 1 {
            listings.push(market.buyer_lists(10, time_ms).await);
        }
        market.freeze_the_buyer().await;

        market.destroy_buyers_frozen_funds().await;
        let newest = listings.pop().expect("expected the newest listing");
        for order_id in &listings {
            assert_eq!(market.escrow(*order_id), None, "the oldest are destroyed");
        }
        assert_eq!(
            market.escrow(newest),
            Some(10),
            "the newest waits for the next"
        );
        market.assert_supply_balanced();

        market.destroy_buyers_frozen_funds().await;
        assert_eq!(market.escrow(newest), None);
        assert_eq!(market.supply(), BASE_SUPPLY - 10 * (limit + 1));
        market.assert_supply_balanced();
    }

    /// A market whose frozen funds only a group of the seller and a second identity destroys,
    /// both signing (the seller still freezes alone), and that second identity.
    fn market_destroyed_by_a_group() -> (Market, Party) {
        let (market, second) = market_with_member(
            |token_configuration: &mut TokenConfiguration| {
                make_token_tradeable_and_freezable(token_configuration);
                token_configuration.set_destroy_frozen_funds_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::NoOne,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            },
            dash_to_credits!(1.0),
            true,
        );
        (market, second.expect("expected the group's second member"))
    }

    /// A group destroy reads the frozen identity's listings again at the signature that
    /// completes it, and destroys what the frozen identity holds then: the amount the proposal
    /// recorded is not a bound. All a frozen identity can still do with a listing is cancel it,
    /// which moves the escrow into the balance the completion destroys anyway, so a cancel
    /// between the signatures only makes the destroy larger. Here the cancelled oldest listing
    /// comes back through the balance, and the newest, past the limit at the proposal, is
    /// destroyed too. Refusing a completion whose amount differs from the proposal's would let
    /// the frozen identity block every group destroy with one cancel.
    #[tokio::test]
    async fn should_destroy_at_least_what_a_group_proposed_after_the_frozen_identity_cancels() {
        let platform_version = PlatformVersion::latest();
        let limit = platform_version
            .system_limits
            .max_frozen_listings_destroyed_per_transition
            .expect("expected the limit at the latest version") as usize;
        let (mut market, mut second) = market_destroyed_by_a_group();
        // Listings of 10, 20, ... base units, one more than a destroy takes, and 100 in the balance
        let amounts: Vec<u64> = (1..=limit as u64 + 1).map(|i| 10 * i).collect();
        let given = amounts.iter().sum::<u64>() + 100;
        market.transfer_to_buyer(given).await;
        let mut listings = vec![];
        for (time_ms, amount) in (1..).zip(&amounts) {
            listings.push(market.buyer_lists(*amount, time_ms).await);
        }
        market.freeze_the_buyer().await;

        // The seller proposes: the oldest `limit` listings and the balance, nothing destroyed yet
        let proposed = 100 + amounts[..limit].iter().sum::<u64>();
        let proposer_nonce = market.seller.take_nonce();
        let propose = BatchTransition::new_token_destroy_frozen_funds_transition(
            market.token_id,
            market.seller.id(),
            market.contract.id(),
            0,
            market.buyer.id(),
            None,
            Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
            &market.seller.key,
            proposer_nonce,
            0,
            &market.seller.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the proposal");
        market.assert_executes(&propose, &at_time(1_000_000));
        assert_eq!(market.supply(), BASE_SUPPLY);
        assert_eq!(market.escrow(listings[0]), Some(10));
        let action_id = TokenDestroyFrozenFundsTransition::calculate_action_id_with_fields(
            market.token_id.as_bytes(),
            market.seller.id().as_bytes(),
            proposer_nonce,
            market.buyer.id().as_bytes(),
        );
        let proposal = market
            .platform
            .drive
            .fetch_active_action_info(market.contract.id(), 0, action_id, None, platform_version)
            .expect("expected the proposed group action");
        let GroupActionEvent::TokenEvent(TokenEvent::DestroyFrozenFunds(frozen, recorded, _)) =
            proposal.event()
        else {
            panic!("expected a destroy frozen funds proposal: {proposal:?}");
        };
        assert_eq!(*frozen, market.buyer.id());
        assert_eq!(
            *recorded, proposed,
            "the proposal records what it would destroy"
        );

        // The frozen identity cancels its oldest listing, whose escrow returns to its balance
        let cancel = market.cancel(listings[0], true).await;
        market.assert_executes(&cancel, &at_time(1_000_001));
        assert_eq!(market.token_balance(market.buyer.id()), Some(110));

        // The second member completes the destroy
        let second_nonce = second.take_nonce();
        let complete = BatchTransition::new_token_destroy_frozen_funds_transition(
            market.token_id,
            second.id(),
            market.contract.id(),
            0,
            market.buyer.id(),
            None,
            Some(
                GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                    GroupStateTransitionInfo {
                        group_contract_position: 0,
                        action_id,
                        action_is_proposer: false,
                    },
                ),
            ),
            &second.key,
            second_nonce,
            0,
            &second.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the completion");
        market.assert_executes(&complete, &at_time(1_000_002));

        assert_eq!(market.token_balance(market.buyer.id()), Some(0));
        for order_id in &listings[1..] {
            assert_eq!(
                market.escrow(*order_id),
                None,
                "every listing left is destroyed"
            );
            assert_eq!(market.listing(*order_id), None);
        }
        assert!(given > *recorded, "the destroy grew past what was proposed");
        assert_eq!(market.supply(), BASE_SUPPLY - given);
        market.assert_supply_balanced();
        let records = market.history("destroyFrozenFunds");
        assert_eq!(
            records
                .last()
                .and_then(|record| record.properties().get("destroyedAmount"))
                .and_then(|amount| amount.to_integer::<u64>().ok()),
            Some(given),
            "the record counts what the completion destroyed"
        );
    }

    /// An offer holds credits, which are not the token issuer's to destroy: it stays, and the
    /// frozen identity can still withdraw it.
    #[tokio::test]
    async fn should_leave_a_frozen_identitys_offers() {
        let mut market = market_with(make_token_tradeable_and_freezable, dash_to_credits!(1.0));
        market.transfer_to_buyer(100).await;
        let (place, order_id) = market.place_bid(1_000, PRICE).await;
        market.assert_executes(&place, &BlockInfo::default());
        market.freeze_the_buyer().await;

        market.destroy_buyers_frozen_funds().await;

        assert_eq!(market.token_balance(market.buyer.id()), Some(0));
        assert_eq!(
            market.offer(order_id).map(|offer| offer.escrow),
            Some(10_000),
            "the offer still holds its escrow"
        );
        assert_eq!(
            market.credit_escrow(order_id),
            Some(10_000),
            "the offer's escrowed credits survive the token destroy"
        );
    }
}
