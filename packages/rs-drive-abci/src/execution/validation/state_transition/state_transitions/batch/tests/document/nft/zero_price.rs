//! A document whose price is 0. From protocol version 16 anyone who may buy it gets it for the
//! fees alone. Before, such a purchase passed validation and failed as an internal error, unless
//! the buyer also owed a purchase action fee.

use super::super::gas_sponsorship::gas_sponsorship_tests::signed_pair;
use super::super::reference_test_setup::{
    assert_successful, create_document, create_transition, process_and_commit_at,
};
use super::*;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::{
    InternalError, SuccessfulExecution,
};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use crate::test::helpers::state_mutation_guard::{
    assert_check_tx_valid_at_all_levels, check_tx_at_all_levels,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::property_names::PRICE;
use dpp::document::Document;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::to_value;
use dpp::prelude::{DataContract, IdentityNonce};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::tests::json_document::json_document_to_json_value;
use dpp::version::mocks::v11_test::TEST_PROTOCOL_VERSION_11;
use drive::drive::Drive;
use serde_json::json;
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;
use std::sync::Arc;

const DOCUMENT_NOT_FOR_SALE: u32 = 40108;
const DOCUMENT_INCORRECT_PURCHASE_PRICE: u32 = 40109;

/// 1 Dash
const START_BALANCE: Credits = 100_000_000_000;

struct Trader {
    id: Identifier,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    nonce: IdentityNonce,
}

impl Trader {
    fn next_nonce(&mut self) -> IdentityNonce {
        self.nonce += 1;
        self.nonce
    }
}

/// A card game, a seller who owns its only card and a buyer
struct Market {
    platform: TempPlatform<MockCoreRPCLike>,
    platform_version: &'static PlatformVersion,
    contract: DataContract,
    seller: Trader,
    buyer: Trader,
    card_id: Identifier,
    time_ms: u64,
}

impl Market {
    /// A card of a type that keeps the history of its prices and purchases, never priced
    async fn new(protocol_version: u32) -> Self {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected a known protocol version");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let [mut seller, buyer] = [958, 450].map(|seed| {
            let (identity, signer, key) = setup_identity(&mut platform, seed, START_BALANCE);
            Trader {
                id: identity.id(),
                signer,
                key,
                nonce: 0,
            }
        });

        let mut contract = json_document_to_json_value(
            "tests/supporting_files/contract/crypto-card-game/crypto-card-game-direct-purchase-documents-mutable.json",
        )
        .expect("expected the card game contract");
        contract["documentSchemas"]["card"]["keepsPricingHistory"] = json!(true);
        contract["documentSchemas"]["card"]["keepsPurchaseHistory"] = json!(true);
        let mut contract = DataContract::from_value(
            to_value(contract).expect("expected the contract to convert"),
            true,
            platform_version,
        )
        .expect("expected the card game with histories to parse");
        contract.set_owner_id(seller.id);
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

        let nonce = seller.next_nonce();
        let state = platform.state.load_full();
        let (card, result) = create_document(
            &platform,
            &state,
            &contract,
            "card",
            &[("attack", 4.into()), ("defense", 7.into())],
            seller.id,
            &seller.key,
            nonce,
            &seller.signer,
            &mut StdRng::seed_from_u64(433),
            platform_version,
        )
        .await;
        assert_successful(&result, "the seller creates the card");

        Self {
            platform,
            platform_version,
            contract,
            seller,
            buyer,
            card_id: card.id(),
            time_ms: 0,
        }
    }

    /// [`Market::new`] with the card priced at `price`, when there is one
    async fn with_price(protocol_version: u32, price: Option<Credits>) -> Self {
        let mut market = Self::new(protocol_version).await;
        if let Some(price) = price {
            market.set_price(price).await;
        }
        market
    }

    fn card_type(&self) -> DocumentTypeRef<'_> {
        self.contract
            .document_type_for_name("card")
            .expect("expected the card document type")
    }

    /// Every stored card
    fn cards(&self) -> Vec<Document> {
        self.platform
            .drive
            .query_documents(
                DriveDocumentQuery::all_items_query(&self.contract, self.card_type(), None),
                None,
                false,
                None,
                Some(self.platform_version.protocol_version),
            )
            .expect("expected to query the cards")
            .documents_owned()
    }

    /// The seller's card
    fn card(&self) -> Document {
        self.cards()
            .into_iter()
            .find(|card| card.id() == self.card_id)
            .expect("expected the card")
    }

    fn price(&self) -> Option<Credits> {
        self.card()
            .properties()
            .get_optional_integer(PRICE)
            .expect("expected a price to be an integer")
    }

    fn balance(&self, identity_id: Identifier) -> Credits {
        self.platform
            .drive
            .fetch_identity_balance(identity_id.to_buffer(), None, self.platform_version)
            .expect("expected to fetch the balance")
            .expect("expected a balance")
    }

    /// The seller's balance less its debt
    fn sellers_net_balance(&self) -> Option<i64> {
        self.platform
            .drive
            .fetch_identity_balance_include_debt(
                self.seller.id.to_buffer(),
                None,
                self.platform_version,
            )
            .expect("expected to fetch the balance and the debt")
    }

    /// What `fee` refunds the seller for the storage it paid for
    fn sellers_refund(&self, fee: &FeeResult) -> Credits {
        fee.fee_refunds
            .calculate_refunds_amount_for_identity(self.seller.id)
            .unwrap_or_default()
    }

    /// Empties the seller's balance and records a debt of `debt`, as an unpaid part of a fee
    /// leaves an identity
    fn put_the_seller_in_debt(&self, debt: Credits) {
        let drive = &self.platform.drive;
        let seller_id = self.seller.id.to_buffer();
        drive
            .remove_from_identity_balance(
                seller_id,
                self.balance(self.seller.id),
                &BlockInfo::default(),
                true,
                None,
                self.platform_version,
            )
            .expect("expected to empty the balance");
        let debt_operation = drive
            .update_identity_negative_credit_operation(seller_id, debt, self.platform_version)
            .expect("expected a debt operation");
        drive
            .apply_batch_low_level_drive_operations(
                None,
                None,
                vec![debt_operation],
                &mut vec![],
                &self.platform_version.drive,
            )
            .expect("expected to store the debt");
        assert_eq!(self.sellers_net_balance(), Some(-(debt as i64)));
    }

    fn credits_in_trees(&self) -> Credits {
        self.platform
            .drive
            .calculate_total_credits_balance(None, &self.platform_version.drive)
            .expect("expected to sum the credits")
            .total_in_trees()
            .expect("expected the credits to add up")
    }

    fn root_hash(&self) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(None, &self.platform_version.drive.grove_version)
            .unwrap()
            .expect("expected the root hash")
    }

    /// The prices the document history contract holds of the card's events of `event_type`,
    /// oldest first
    fn recorded_prices(&self, event_type: &str) -> Vec<Credits> {
        let history = self
            .platform
            .drive
            .cache
            .system_data_contracts
            .load_document_history(self.platform_version)
            .expect("expected the document history contract");
        let mut events: Vec<(Option<u64>, Credits)> = self
            .platform
            .drive
            .query_documents(
                DriveDocumentQuery::all_items_query(
                    &history,
                    history
                        .document_type_for_name(event_type)
                        .expect("expected the event type"),
                    None,
                ),
                None,
                false,
                None,
                Some(self.platform_version.protocol_version),
            )
            .expect("expected to query the history")
            .documents()
            .iter()
            .map(|event| {
                assert_eq!(
                    event
                        .properties()
                        .get_identifier("documentId")
                        .expect("expected the document of the event"),
                    self.card_id
                );
                let price = event
                    .properties()
                    .get_integer("price")
                    .expect("expected the price of the event");
                (event.created_at(), price)
            })
            .collect();
        events.sort();
        events.into_iter().map(|(_, price)| price).collect()
    }

    /// Processes `transition` in a block of its own, later than the one before, and commits it
    fn process(&mut self, transition: &StateTransition) -> StateTransitionExecutionResult {
        self.time_ms += 1_000;
        process_and_commit_at(
            &self.platform,
            &self.platform.state.load(),
            transition,
            &BlockInfo::default_with_time(self.time_ms),
            self.platform_version,
        )
        .into_execution_results()
        .remove(0)
    }

    async fn set_price(&mut self, price: Credits) -> StateTransition {
        let mut card = self.card();
        card.increment_revision().expect("revision increments");
        let nonce = self.seller.next_nonce();
        let transition = BatchTransition::new_document_update_price_transition_from_document(
            card,
            self.card_type(),
            price,
            &self.seller.key,
            nonce,
            0,
            None,
            &self.seller.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected the price update");
        assert_check_tx_valid_at_all_levels(
            &self.platform,
            &transition
                .serialize_to_bytes()
                .expect("expected to serialize"),
            "a price update",
        );
        assert_matches!(self.process(&transition), SuccessfulExecution { .. });
        assert_eq!(self.price(), Some(price));
        transition
    }

    /// The seller transfers the card to itself
    async fn transfer_to_owner(&mut self) {
        let mut card = self.card();
        card.increment_revision().expect("revision increments");
        let nonce = self.seller.next_nonce();
        let transition = BatchTransition::new_document_transfer_transition_from_document(
            card,
            self.card_type(),
            self.seller.id,
            &self.seller.key,
            nonce,
            0,
            None,
            &self.seller.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected the transfer");
        assert_matches!(self.process(&transition), SuccessfulExecution { .. });
        assert_eq!(self.card().owner_id(), self.seller.id);
    }

    /// The buyer's purchase of the card for `offered`, with `nonce`
    async fn purchase_with_nonce(&self, offered: Credits, nonce: IdentityNonce) -> StateTransition {
        let mut card = self.card();
        card.increment_revision().expect("revision increments");
        BatchTransition::new_document_purchase_transition_from_document(
            card,
            self.card_type(),
            self.buyer.id,
            offered,
            &self.buyer.key,
            nonce,
            0,
            None,
            &self.buyer.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected the purchase")
    }

    async fn purchase(&mut self, offered: Credits) -> StateTransition {
        let nonce = self.buyer.next_nonce();
        self.purchase_with_nonce(offered, nonce).await
    }

    /// The buyer's purchase for `offered` passes check tx and moves the card to it
    async fn buy(&mut self, offered: Credits) -> (StateTransition, FeeResult) {
        let purchase = self.purchase(offered).await;
        assert_check_tx_valid_at_all_levels(
            &self.platform,
            &purchase
                .serialize_to_bytes()
                .expect("expected to serialize"),
            "a purchase",
        );
        let revision = self.card().revision();
        let result = self.process(&purchase);
        let SuccessfulExecution { fee_result, .. } = result else {
            panic!("expected the purchase to execute, got {result:?}");
        };
        let card = self.card();
        assert_eq!(card.owner_id(), self.buyer.id);
        assert_eq!(card.revision(), revision.map(|revision| revision + 1));
        assert_eq!(self.price(), None, "a bought card is no longer listed");
        (purchase, fee_result)
    }

    /// The buyer's purchase for `offered` is refused with `code`: by check tx for free, and by
    /// a block for the gas, which moves nothing else
    async fn assert_refused(&mut self, offered: Credits, code: u32) {
        let listed = self.card();
        let (seller, buyer) = (self.seller.id, self.buyer.id);
        let (seller_before, buyer_before) = (self.balance(seller), self.balance(buyer));
        let purchase = self.purchase(offered).await;

        for (level, result) in check_tx_at_all_levels(
            &self.platform,
            &purchase
                .serialize_to_bytes()
                .expect("expected to serialize"),
        ) {
            let codes: Vec<u32> = result
                .unwrap_or_else(|error| panic!("check tx {level:?} failed: {error}"))
                .errors
                .iter()
                .map(ErrorWithCode::code)
                .collect();
            assert_eq!(codes, vec![code], "check tx {level:?}, for {offered}");
        }
        let result = self.process(&purchase);

        let PaidConsensusError {
            error, actual_fees, ..
        } = result
        else {
            panic!("expected a paid refusal, got {result:?}");
        };
        assert_eq!(error.code(), code, "for {offered}: {error}");
        assert_eq!(
            self.balance(buyer),
            buyer_before - actual_fees.total_base_fee()
        );
        assert_eq!(self.balance(seller), seller_before);
        assert_eq!(self.card(), listed);
        assert_eq!(self.recorded_prices("purchase"), Vec::<Credits>::new());
    }

    /// The documents the proof of `transition` shows it left
    fn proved_documents(
        &self,
        transition: &StateTransition,
    ) -> BTreeMap<Identifier, Option<Document>> {
        let proof = self
            .platform
            .drive
            .prove_state_transition(transition, None, self.platform_version)
            .expect("expected to prove the transition")
            .into_data()
            .expect("expected a proof");
        let contract = Arc::new(self.contract.clone());
        let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            transition,
            &BlockInfo::default_with_time(self.time_ms),
            &proof,
            &|_| Ok(Some(contract.clone())),
            self.platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(root_hash, self.root_hash());
        match outcome.into_result() {
            StateTransitionProofResult::VerifiedDocuments(documents) => documents,
            other => panic!("expected documents, got {other:?}"),
        }
    }

    /// Moves the chain to `protocol_version` as the first block of its epoch does
    fn activate(&mut self, protocol_version: u32) {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected a known protocol version");
        let previous = self.platform_version.protocol_version;
        let mut upgraded = PlatformState::clone(&self.platform.state.load());
        upgraded.set_current_protocol_version_in_consensus(protocol_version);
        upgraded.set_next_epoch_protocol_version(protocol_version);
        let transaction = self.platform.drive.grove.start_transaction();
        self.platform
            .perform_events_on_first_block_of_protocol_change(
                &upgraded,
                &mut PlatformState::clone(&upgraded),
                &BlockInfo::default_with_time(self.time_ms),
                &transaction,
                previous,
                platform_version,
            )
            .expect("expected to perform the upgrade");
        self.platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the upgrade");
        self.platform.state.store(Arc::new(upgraded));
        self.platform_version = platform_version;
    }
}

fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

/// A free document costs its buyer the gas. The seller gets the refund for the storage it paid
/// for, as in any sale, and nothing else: the price of 0 repays none of a debt.
#[tokio::test]
async fn should_sell_a_document_priced_at_zero_for_the_gas_alone() {
    for sellers_debt in [None, Some(START_BALANCE)] {
        let mut market = Market::with_price(latest(), Some(0)).await;
        if let Some(debt) = sellers_debt {
            market.put_the_seller_in_debt(debt);
        }
        let seller_before = market.sellers_net_balance().expect("the seller exists");
        let credits_before = market.credits_in_trees();

        let (_, fee) = market.buy(0).await;

        let refund = market.sellers_refund(&fee);

        assert!(fee.total_base_fee() > 0);
        assert_eq!(
            market.balance(market.buyer.id),
            START_BALANCE - fee.total_base_fee()
        );
        assert_eq!(
            market.sellers_net_balance(),
            Some(seller_before + refund as i64),
            "with a debt of {sellers_debt:?}"
        );
        assert_eq!(
            market.credits_in_trees(),
            credits_before - fee.total_base_fee() + refund
        );
        assert_eq!(market.recorded_prices("purchase"), vec![0]);
    }
}

#[tokio::test]
async fn should_refuse_a_price_offered_for_a_document_priced_at_zero() {
    let mut market = Market::with_price(latest(), Some(0)).await;
    for offered in [1, 5] {
        market
            .assert_refused(offered, DOCUMENT_INCORRECT_PURCHASE_PRICE)
            .await;
    }
    market.buy(0).await;
}

/// A price of 0 is a listing and no price is none, so an owner ends a free offer with a transfer
/// to itself.
#[tokio::test]
async fn should_refuse_a_purchase_at_zero_of_a_document_that_is_not_listed() {
    let mut never_listed = Market::new(latest()).await;
    never_listed.assert_refused(0, DOCUMENT_NOT_FOR_SALE).await;

    for protocol_version in [15, latest()] {
        let mut market = Market::with_price(protocol_version, Some(0)).await;
        market.transfer_to_owner().await;
        assert_eq!(market.price(), None);
        for offered in [0, 5] {
            market.assert_refused(offered, DOCUMENT_NOT_FOR_SALE).await;
        }
    }
}

/// The buyer creates a card and takes the free one in one batch.
#[tokio::test]
async fn should_sell_a_document_priced_at_zero_beside_another_item_of_a_batch() {
    let mut market = Market::with_price(TEST_PROTOCOL_VERSION_11, Some(0)).await;
    let (first_nonce, second_nonce) = (market.buyer.next_nonce(), market.buyer.next_nonce());
    let (created, creation) = create_transition(
        &market.contract,
        "card",
        &[("attack", 5.into()), ("defense", 8.into())],
        market.buyer.id,
        &market.buyer.key,
        first_nonce,
        &market.buyer.signer,
        &mut StdRng::seed_from_u64(434),
        market.platform_version,
    )
    .await;
    let purchase = market.purchase_with_nonce(0, second_nonce).await;
    let batch = signed_pair(creation, purchase, &market.buyer.signer, &market.buyer.key).await;
    let seller_before = market.balance(market.seller.id);

    let result = market.process(&batch);

    let SuccessfulExecution { fee_result, .. } = result else {
        panic!("expected the batch to execute, got {result:?}");
    };
    let owners: BTreeMap<_, _> = market
        .cards()
        .iter()
        .map(|card| (card.id(), card.owner_id()))
        .collect();
    assert_eq!(
        owners,
        BTreeMap::from([
            (created.id(), market.buyer.id),
            (market.card_id, market.buyer.id)
        ])
    );
    assert_eq!(market.price(), None);
    assert_eq!(
        market.balance(market.buyer.id),
        START_BALANCE - fee_result.total_base_fee()
    );
    assert_eq!(
        market.balance(market.seller.id),
        seller_before + market.sellers_refund(&fee_result),
        "the seller gets a storage refund and no price"
    );
}

/// A price update to 0 is one like any other: stored, recorded and replaced by the next.
#[tokio::test]
async fn should_end_a_free_offer_with_a_new_price() {
    let mut market = Market::with_price(latest(), Some(0)).await;
    market.set_price(1).await;
    assert_eq!(market.recorded_prices("priceUpdate"), vec![0, 1]);

    market
        .assert_refused(0, DOCUMENT_INCORRECT_PURCHASE_PRICE)
        .await;
    market.buy(1).await;
    assert_eq!(market.recorded_prices("purchase"), vec![1]);
}

/// The purchase passes validation and Drive fails to estimate the removal of 0 credits: an
/// internal error, with which no block is accepted.
#[tokio::test]
async fn should_not_execute_a_purchase_at_zero_at_protocol_version_15() {
    let mut market = Market::with_price(15, Some(0)).await;
    let purchase = market.purchase(0).await;
    let root_before = market.root_hash();

    for (level, result) in check_tx_at_all_levels(
        &market.platform,
        &purchase
            .serialize_to_bytes()
            .expect("expected to serialize"),
    ) {
        let error = result
            .err()
            .unwrap_or_else(|| panic!("expected check tx {level:?} to fail"));
        assert!(
            error.to_string().contains("critical balance overflow"),
            "{level:?}: {error}"
        );
    }
    assert_matches!(
        market.process(&purchase),
        InternalError(message) if message.contains("critical balance overflow")
    );
    assert_eq!(market.root_hash(), root_before, "nothing is written");
}

/// No document is migrated: one priced at 0 before the upgrade is free after it.
#[tokio::test]
async fn should_sell_after_the_upgrade_a_document_priced_at_zero_before_it() {
    let mut market = Market::with_price(15, Some(0)).await;
    market.activate(16);
    assert_eq!(market.price(), Some(0));

    market.buy(0).await;
}

#[tokio::test]
async fn should_prove_a_price_update_to_zero_and_a_purchase_at_zero() {
    let mut market = Market::new(latest()).await;
    let update = market.set_price(0).await;
    assert_eq!(
        market.proved_documents(&update),
        BTreeMap::from([(market.card_id, Some(market.card()))])
    );

    let (purchase, _) = market.buy(0).await;
    assert_eq!(
        market.proved_documents(&purchase),
        BTreeMap::from([(market.card_id, Some(market.card()))])
    );
}
