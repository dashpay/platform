//! The sale of fee shares, through the whole processing pipeline: an offer is held to its
//! seller's free shares when it is set and to the shares its seller holds afterwards, a
//! purchase settles both holdings and moves the price at the seller's price, a refusal is paid
//! for and changes nothing else, a batch of several items lets each item see what the ones
//! before it left, check tx reserves what a block bills, and the proofs show what was written.
//!
//! Fee shares exist from protocol version 16: these run under the latest protocol version.

use super::*;
use crate::execution::validation::state_transition::tests::setup_identity_without_adding_it;
use dpp::balances::credits::MAX_CREDITS;
use dpp::dash_to_credits;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareOffer, ContractFeeShareOfferState, ContractFeeSharePurchaseState,
    FeeShareOfferChange, FeeSharePurchaseSettlement,
};
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::share_purchase_transition::{
    SharePurchaseTransition, SharePurchaseTransitionV0,
};
use dpp::state_transition::batch_transition::share_set_price_transition::{
    ShareSetPriceTransition, ShareSetPriceTransitionV0,
};
use drive::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::SharePurchaseTransitionAction;
use drive::state_transition_action::batch::batched_transition::share_transition::share_set_price_transition_action::ShareSetPriceTransitionAction;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use simple_signer::signer::SimpleSigner;

const IDENTITY_INSUFFICIENT_BALANCE: u32 = 40210;
const IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED: u32 = 40218;
const INVALID_FEE_SHARE_PRICE: u32 = 10909;
const INVALID_FEE_SHARE_AGREED_PRICE: u32 = 10910;
const FEE_SHARE_PURCHASE_FROM_OURSELF: u32 = 10911;
const FEE_SHARE_OFFER_NOT_FOUND: u32 = 41130;
const FEE_SHARE_OFFER_INSUFFICIENT: u32 = 41131;
const FEE_SHARE_PURCHASE_PRICE_TOO_LOW: u32 = 41132;

fn base(contract_id: Identifier, nonce: IdentityNonce) -> ShareBaseTransition {
    ShareBaseTransition::V0(ShareBaseTransitionV0 {
        identity_contract_nonce: nonce,
        data_contract_id: contract_id,
    })
}

/// A `setPrice` item: an offer of `shares` at `price_per_share`, or a withdrawal.
fn set_price_item(
    contract_id: Identifier,
    nonce: IdentityNonce,
    offer: Option<(u32, Credits)>,
) -> BatchedTransition {
    BatchedTransition::Share(ShareTransition::SetPrice(ShareSetPriceTransition::V0(
        ShareSetPriceTransitionV0 {
            base: base(contract_id, nonce),
            offer: offer.map(|(shares, price_per_share)| ContractFeeShareOffer {
                shares,
                price_per_share,
            }),
        },
    )))
}

fn purchase_item(
    contract_id: Identifier,
    nonce: IdentityNonce,
    seller: Identifier,
    shares: u32,
    total_agreed_price: Credits,
) -> BatchedTransition {
    BatchedTransition::Share(ShareTransition::Purchase(SharePurchaseTransition::V0(
        SharePurchaseTransitionV0 {
            base: base(contract_id, nonce),
            seller_id: seller,
            shares,
            total_agreed_price,
        },
    )))
}

fn offered(shares: u32, price_per_share: Credits) -> Option<ContractFeeShareOffer> {
    Some(ContractFeeShareOffer {
        shares,
        price_per_share,
    })
}

/// Everything the sale can change, for the checks around a step
#[derive(Debug, PartialEq, Clone)]
struct Ledger {
    pot: Credits,
    paid_out: Option<u128>,
    holdings: Vec<Option<ContractFeeShareHolding>>,
    offers: Vec<Option<ContractFeeShareOffer>>,
    balances: Vec<Credits>,
}

impl Setup {
    fn offer(
        &self,
        actor: &Actor,
        transaction: Option<&Transaction<'_>>,
    ) -> Option<ContractFeeShareOffer> {
        self.platform
            .drive
            .fetch_contract_fee_share_offer(self.contract.id(), actor.id(), transaction, version())
            .expect("expected to fetch the offer")
    }

    fn ledger(&self, transaction: Option<&Transaction<'_>>) -> Ledger {
        let books = self.books(transaction);
        Ledger {
            pot: books.pot,
            paid_out: books.paid_out,
            holdings: books.holdings,
            offers: self
                .everyone()
                .iter()
                .map(|actor| self.offer(actor, transaction))
                .collect(),
            balances: self
                .everyone()
                .iter()
                .map(|actor| self.credits(actor, transaction))
                .collect(),
        }
    }

    fn index_of(&self, actor: &Actor) -> usize {
        self.everyone()
            .iter()
            .position(|other| other.id() == actor.id())
            .expect("expected one of the four identities")
    }

    /// A batch of one `setPrice` by `seller`
    async fn set_price(&self, seller: &Actor, offer: Option<(u32, Credits)>) -> StateTransition {
        signed_batch(
            seller,
            vec![set_price_item(
                self.contract.id(),
                seller.contract_nonce(),
                offer,
            )],
        )
        .await
    }

    /// A batch of one purchase by `buyer`
    async fn purchase(
        &self,
        buyer: &Actor,
        seller: &Actor,
        shares: u32,
        total_agreed_price: Credits,
    ) -> StateTransition {
        signed_batch(
            buyer,
            vec![purchase_item(
                self.contract.id(),
                buyer.contract_nonce(),
                seller.id(),
                shares,
                total_agreed_price,
            )],
        )
        .await
    }

    /// Writes an offer straight into Drive, for the states no transition reaches on its own
    fn write_offer(&self, seller: &Actor, shares: u32, price_per_share: Credits) {
        self.platform
            .drive
            .apply_drive_operations(
                vec![DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::SetFeeShareOffer {
                        contract_id: self.contract.id(),
                        seller_id: seller.id(),
                        offer: ContractFeeShareOffer {
                            shares,
                            price_per_share,
                        },
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                version(),
            )
            .expect("expected to write the offer");
    }

    /// Processes `transition` alone in a block; it must succeed, and the block's total
    /// credits check must hold: the credits in the trees fall by the gas alone. Returns the
    /// gas.
    fn accepted(
        &self,
        transition: &StateTransition,
        time_ms: TimestampMillis,
        transaction: &Transaction<'_>,
    ) -> Credits {
        let credits_before = self.credits_in_trees(transaction);
        let result = self.process(transition, time_ms, transaction);
        assert_success(&result);
        let gas = gas(&result);
        assert_eq!(credits_before - self.credits_in_trees(transaction), gas);
        gas
    }

    /// Processes and commits a `setPrice` by `seller` that must succeed, and checks that it
    /// changed the offer and the seller's balance by the gas, and nothing else.
    async fn offers_for_sale(
        &self,
        seller: &Actor,
        offer: Option<(u32, Credits)>,
        time_ms: TimestampMillis,
    ) {
        let transition = self.set_price(seller, offer).await;
        let transaction = self.platform.drive.grove.start_transaction();
        let before = self.ledger(Some(&transaction));
        let gas = self.accepted(&transition, time_ms, &transaction);
        let mut expected = before;
        let index = self.index_of(seller);
        expected.balances[index] -= gas;
        expected.offers[index] = offer.and_then(|(shares, price)| offered(shares, price));
        assert_eq!(self.ledger(Some(&transaction)), expected);
        self.commit(transaction);
    }

    /// Processes and commits a purchase that must succeed, charged `price`: the buyer pays the
    /// price and the gas, the seller gets the price, nobody else's balance moves, the pot and
    /// what was paid out stay, and the block's total credits check holds.
    async fn buys(
        &self,
        buyer: &Actor,
        seller: &Actor,
        shares: u32,
        total_agreed_price: Credits,
        price: Credits,
        time_ms: TimestampMillis,
    ) {
        let transition = self
            .purchase(buyer, seller, shares, total_agreed_price)
            .await;
        let transaction = self.platform.drive.grove.start_transaction();
        let before = self.ledger(Some(&transaction));
        let gas = self.accepted(&transition, time_ms, &transaction);
        let after = self.ledger(Some(&transaction));
        let mut balances = before.balances.clone();
        balances[self.index_of(buyer)] -= price + gas;
        balances[self.index_of(seller)] += price;
        assert_eq!(after.balances, balances);
        assert_eq!(after.pot, before.pot);
        assert_eq!(after.paid_out, before.paid_out);
        self.commit(transaction);
    }

    /// Processes a batch of the one `item` by `signer` that must be refused with `code`, paid,
    /// with the nonce bumped and nothing else changed, and commits it. Check tx answers with
    /// `mempool_codes`, first and on recheck.
    async fn refused(
        &self,
        signer: &Actor,
        item: BatchedTransition,
        time_ms: TimestampMillis,
        code: u32,
        mempool_codes: &[u32],
    ) {
        let contract_id = item.borrow_as_ref().data_contract_id();
        let transition = signed_batch(signer, vec![item]).await;
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            assert_eq!(
                self.check_tx_codes(&transition, level, version()),
                mempool_codes,
                "check tx at {level:?}"
            );
        }

        let transaction = self.platform.drive.grove.start_transaction();
        let tx = Some(&transaction);
        let before = self.ledger(tx);
        let nonce_before = self.contract_nonce(signer, contract_id, tx);
        let credits_before = self.credits_in_trees(&transaction);

        let result = self.process(&transition, time_ms, &transaction);

        assert_paid_with_code(&result, code);
        let gas = gas(&result);
        assert!(gas > 0, "a refusal with a fee is paid for");
        let mut expected = before;
        expected.balances[self.index_of(signer)] -= gas;
        assert_eq!(self.ledger(tx), expected);
        assert!(
            self.contract_nonce(signer, contract_id, tx) > nonce_before,
            "a refusal with a fee bumps the nonce"
        );
        assert_eq!(credits_before - self.credits_in_trees(&transaction), gas);
        self.commit(transaction);
    }

    /// Processes a batch of the one `item` by `signer` that must be refused with `code`
    /// without a fee, by check tx and by a block, leaving the nonce and every balance alone.
    /// `item` is built with the nonce [`Self::unused_nonce`] gives, which stays unused.
    async fn refused_unpaid(&self, signer: &Actor, item: BatchedTransition, code: u32) {
        let transition = signed_batch(signer, vec![item]).await;
        assert_eq!(
            self.check_tx_codes(&transition, CheckTxLevel::FirstTimeCheck, version()),
            vec![code]
        );

        let transaction = self.platform.drive.grove.start_transaction();
        let tx = Some(&transaction);
        let before = self.ledger(tx);
        let nonce_before = self.contract_nonce(signer, self.contract.id(), tx);

        let result = self.process(&transition, NOW, &transaction);

        assert_unpaid_with_code(&result, code);
        assert_eq!(self.ledger(tx), before);
        assert_eq!(
            self.contract_nonce(signer, self.contract.id(), tx),
            nonce_before
        );
    }
}

/// The next nonce of `actor` for the contract, without using it: for an item that is refused
/// before its nonce is.
fn unused_nonce(actor: &Actor) -> IdentityNonce {
    actor.next_contract_nonce.get()
}

/// The owner holds 600,000 of a million shares, and the pot has taken in 12 credits a share,
/// when it offers 200,000 of them at 1,000 credits each. An identity that holds none buys
/// 50,000 and agrees to pay up to 60,000,000: it is charged the seller's price, 50,000,000.
/// Both holdings are settled at 12, what the 600,000 shares earned stays the seller's, the
/// buyer starts with nothing owed, and the offer shrinks by what was bought.
#[tokio::test]
async fn should_sell_shares_at_the_sellers_price_and_settle_both_holdings() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    setup.fill(12_345_000, None);
    assert_eq!(setup.owed(&setup.owner, 1_000_000, None), 7_200_000);

    setup
        .offers_for_sale(&setup.owner, Some((200_000, 1_000)), NOW)
        .await;
    // Offering moves nothing: the shares stay in the holding, unsettled, and keep earning.
    assert_eq!(setup.holding(&setup.owner, None), held(600_000, 0, 0));
    assert_eq!(setup.offer(&setup.owner, None), offered(200_000, 1_000));

    setup
        .buys(
            &setup.stranger,
            &setup.owner,
            50_000,
            60_000_000,
            50_000_000,
            NOW,
        )
        .await;

    assert_eq!(
        setup.holding(&setup.owner, None),
        held(550_000, 12, 7_200_000)
    );
    assert_eq!(setup.holding(&setup.stranger, None), held(50_000, 12, 0));
    assert_eq!(setup.offer(&setup.owner, None), offered(150_000, 1_000));
    assert_eq!(setup.offer(&setup.stranger, None), None);
    // Nobody else's holding is touched.
    assert_eq!(setup.holding(&setup.partner_a, None), held(300_000, 0, 0));
    assert_eq!(setup.holding(&setup.partner_b, None), held(100_000, 0, 0));
    assert_eq!(setup.owed(&setup.owner, 1_000_000, None), 7_200_000);
    assert_eq!(setup.owed(&setup.stranger, 1_000_000, None), 0);
    setup.assert_the_books_balance(1_000_000, 12_345_000, None);

    // 655,000 more arrive: 13 credits a share. The thirteenth goes to who holds the shares
    // now.
    setup.fill(655_000, None);
    assert_eq!(
        setup.owed(&setup.owner, 1_000_000, None),
        7_200_000 + 550_000
    );
    assert_eq!(setup.owed(&setup.stranger, 1_000_000, None), 50_000);
    setup.assert_the_books_balance(1_000_000, 13_000_000, None);
}

/// Any part of an offer may be bought, by anyone, until nothing is left of it: the offer
/// shrinks with every purchase and is removed with the last share, and so is the holding of a
/// seller left with no shares and nothing unclaimed. Nothing can be bought from it then.
#[tokio::test]
async fn should_sell_an_offer_in_parts_until_it_is_gone() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.partner_b;
    setup.offers_for_sale(seller, Some((100_000, 7)), NOW).await;

    setup
        .buys(&setup.stranger, seller, 40_000, 280_000, 280_000, NOW)
        .await;
    assert_eq!(setup.offer(seller, None), offered(60_000, 7));
    assert_eq!(setup.holding(seller, None), held(60_000, 0, 0));

    // A holder buys too, the contract owner among them.
    setup
        .buys(&setup.owner, seller, 59_999, 419_993, 419_993, NOW)
        .await;
    assert_eq!(setup.offer(seller, None), offered(1, 7));
    assert_eq!(setup.holding(&setup.owner, None), held(659_999, 0, 0));

    setup.buys(&setup.stranger, seller, 1, 7, 7, NOW).await;
    assert_eq!(setup.offer(seller, None), None);
    assert_eq!(setup.holding(seller, None), None);
    assert_eq!(setup.holding(&setup.stranger, None), held(40_001, 0, 0));
    setup.assert_the_books_balance(1_000_000, 0, None);

    setup
        .refused(
            &setup.partner_a,
            purchase_item(
                setup.contract.id(),
                setup.partner_a.contract_nonce(),
                seller.id(),
                1,
                7,
            ),
            NOW,
            FEE_SHARE_OFFER_NOT_FOUND,
            &[FEE_SHARE_OFFER_NOT_FOUND],
        )
        .await;
}

/// A new offer replaces the one the seller has, whatever it was: more shares or fewer, a
/// higher price or a lower one. The withdrawal removes it, and a second withdrawal has nothing
/// to remove.
#[tokio::test]
async fn should_replace_an_offer_and_withdraw_it() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.partner_a;

    setup
        .offers_for_sale(seller, Some((300_000, 50)), NOW)
        .await;
    setup.offers_for_sale(seller, Some((10, 49)), NOW).await;
    setup
        .offers_for_sale(seller, Some((299_999, 51)), NOW)
        .await;
    assert_eq!(setup.offer(seller, None), offered(299_999, 51));

    setup.offers_for_sale(seller, None, NOW).await;
    assert_eq!(setup.offer(seller, None), None);
    // The shares were never anywhere but in the holding.
    assert_eq!(setup.holding(seller, None), held(300_000, 0, 0));

    setup
        .refused(
            seller,
            set_price_item(setup.contract.id(), seller.contract_nonce(), None),
            NOW,
            FEE_SHARE_OFFER_NOT_FOUND,
            &[],
        )
        .await;
}

/// Each state rule of `setPrice` refuses with its own code, with a fee and a nonce bump, and
/// changes nothing else. Check tx validates no state for it, so it admits what only the state
/// refuses, and refuses with the block's code what the contract alone shows.
#[tokio::test]
async fn should_refuse_an_offer_the_state_does_not_allow_with_a_fee_and_a_nonce_bump() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();

    // An identity without a holding holds no shares to offer.
    setup
        .refused(
            &setup.stranger,
            set_price_item(contract_id, setup.stranger.contract_nonce(), Some((1, 5))),
            NOW,
            FEE_SHARE_HOLDING_INSUFFICIENT,
            &[],
        )
        .await;
    // One share more than the holding.
    setup
        .refused(
            &setup.partner_b,
            set_price_item(
                contract_id,
                setup.partner_b.contract_nonce(),
                Some((100_001, 5)),
            ),
            NOW,
            FEE_SHARE_HOLDING_INSUFFICIENT,
            &[],
        )
        .await;
    // The withdrawal of an offer that is not there.
    setup
        .refused(
            &setup.owner,
            set_price_item(contract_id, setup.owner.contract_nonce(), None),
            NOW,
            FEE_SHARE_OFFER_NOT_FOUND,
            &[],
        )
        .await;
    // A contract that does not exist: the lookup happened and the signer is known, so it is
    // paid for too.
    let missing = Identifier::from([0x6b; 32]);
    for offer in [Some((1, 5)), None] {
        setup
            .refused(
                &setup.partner_a,
                set_price_item(missing, setup.partner_a.contract_nonce(), offer),
                NOW,
                DATA_CONTRACT_NOT_PRESENT,
                &[DATA_CONTRACT_NOT_PRESENT],
            )
            .await;
    }
    // Every share the signer holds is fine.
    setup
        .offers_for_sale(&setup.partner_b, Some((100_000, 5)), NOW)
        .await;
}

/// On a contract that declares no fee shares there is nothing to offer and nothing to buy:
/// both are refused with a fee, by check tx too, since the contract alone shows it.
#[tokio::test]
async fn should_refuse_the_sale_on_a_contract_without_fee_shares() {
    let setup = Setup::new([0, 0, 0]).await;
    let contract_id = setup.contract.id();
    for item in [
        set_price_item(contract_id, setup.owner.contract_nonce(), Some((1, 1))),
        set_price_item(contract_id, setup.owner.contract_nonce(), None),
        purchase_item(
            contract_id,
            setup.owner.contract_nonce(),
            setup.stranger.id(),
            1,
            1,
        ),
    ] {
        setup
            .refused(
                &setup.owner,
                item,
                NOW,
                FEE_SHARES_NOT_DECLARED,
                &[FEE_SHARES_NOT_DECLARED],
            )
            .await;
    }
}

/// The pure-data rules of `setPrice` refuse without a fee, in check tx and in a block, and
/// leave the nonce unused: 1 to a million shares, at 1 credit or more each, costing as a whole
/// no more credits than there are.
#[tokio::test]
async fn should_refuse_an_offer_that_breaks_a_structure_rule_without_a_fee() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    let owner = &setup.owner;
    for (offer, code) in [
        ((0, 5), INVALID_FEE_SHARE_AMOUNT),
        ((1_000_001, 5), INVALID_FEE_SHARE_AMOUNT),
        ((u32::MAX, 5), INVALID_FEE_SHARE_AMOUNT),
        ((5, 0), INVALID_FEE_SHARE_PRICE),
        // One credit more than there are, for one share and for a million.
        ((1, MAX_CREDITS + 1), INVALID_FEE_SHARE_PRICE),
        (
            (1_000_000, MAX_CREDITS / 1_000_000 + 1),
            INVALID_FEE_SHARE_PRICE,
        ),
        // A product that does not fit in 64 bits.
        ((1_000_000, u64::MAX), INVALID_FEE_SHARE_PRICE),
    ] {
        setup
            .refused_unpaid(
                owner,
                set_price_item(contract_id, unused_nonce(owner), Some(offer)),
                code,
            )
            .await;
    }
    // The largest offers there are: one share at every credit there is, and every share a
    // holder has at the highest price the whole offer still fits.
    setup
        .offers_for_sale(owner, Some((1, MAX_CREDITS)), NOW)
        .await;
    setup
        .offers_for_sale(owner, Some((600_000, MAX_CREDITS / 600_000)), NOW)
        .await;
    // And the smallest.
    setup.offers_for_sale(owner, Some((1, 1)), NOW).await;
}

/// The pure-data rules of a purchase refuse without a fee, in check tx and in a block, and
/// leave the nonce unused: 1 to a million shares, not from the signer, for an agreed total
/// between 1 credit a share and the most credits there are.
#[tokio::test]
async fn should_refuse_a_purchase_that_breaks_a_structure_rule_without_a_fee() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    setup
        .offers_for_sale(&setup.owner, Some((600_000, 1)), NOW)
        .await;
    let buyer = &setup.stranger;
    let seller = setup.owner.id();
    for (seller, shares, agreed, code) in [
        (seller, 0, 5, INVALID_FEE_SHARE_AMOUNT),
        (seller, 1_000_001, MAX_CREDITS, INVALID_FEE_SHARE_AMOUNT),
        (buyer.id(), 5, 5, FEE_SHARE_PURCHASE_FROM_OURSELF),
        (seller, 1, 0, INVALID_FEE_SHARE_AGREED_PRICE),
        (seller, 5, 4, INVALID_FEE_SHARE_AGREED_PRICE),
        (seller, 1, MAX_CREDITS + 1, INVALID_FEE_SHARE_AGREED_PRICE),
        (seller, 5, u64::MAX, INVALID_FEE_SHARE_AGREED_PRICE),
    ] {
        setup
            .refused_unpaid(
                buyer,
                purchase_item(contract_id, unused_nonce(buyer), seller, shares, agreed),
                code,
            )
            .await;
    }
    // The smallest purchase there is: one share for one credit.
    setup.buys(buyer, &setup.owner, 1, 1, 1, NOW).await;
    assert_eq!(setup.holding(buyer, None), held(1, 0, 0));
}

/// Each state rule of a purchase refuses with its own code, with a fee and a nonce bump, and
/// changes nothing else. The offer is read in check tx as in a block, so what the offer shows
/// is refused there with the block's code.
#[tokio::test]
async fn should_refuse_a_purchase_the_state_does_not_allow_with_a_fee_and_a_nonce_bump() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    let buyer = &setup.stranger;
    setup
        .offers_for_sale(&setup.owner, Some((1_000, 10)), NOW)
        .await;

    // A seller without an offer, with shares and without.
    for seller in [&setup.partner_a, &setup.partner_b] {
        setup
            .refused(
                buyer,
                purchase_item(contract_id, buyer.contract_nonce(), seller.id(), 1, 100),
                NOW,
                FEE_SHARE_OFFER_NOT_FOUND,
                &[FEE_SHARE_OFFER_NOT_FOUND],
            )
            .await;
    }
    // A seller that is no identity offers nothing either.
    setup
        .refused(
            buyer,
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                Identifier::from([0x5a; 32]),
                1,
                100,
            ),
            NOW,
            FEE_SHARE_OFFER_NOT_FOUND,
            &[FEE_SHARE_OFFER_NOT_FOUND],
        )
        .await;
    // One share more than is offered.
    setup
        .refused(
            buyer,
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                setup.owner.id(),
                1_001,
                MAX_CREDITS,
            ),
            NOW,
            FEE_SHARE_OFFER_INSUFFICIENT,
            &[FEE_SHARE_OFFER_INSUFFICIENT],
        )
        .await;
    // One credit less than the shares cost at the seller's price.
    setup
        .refused(
            buyer,
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                setup.owner.id(),
                1_000,
                9_999,
            ),
            NOW,
            FEE_SHARE_PURCHASE_PRICE_TOO_LOW,
            &[FEE_SHARE_PURCHASE_PRICE_TOO_LOW],
        )
        .await;
    // A contract that does not exist.
    setup
        .refused(
            buyer,
            purchase_item(
                Identifier::from([0x6b; 32]),
                buyer.contract_nonce(),
                setup.owner.id(),
                1,
                100,
            ),
            NOW,
            DATA_CONTRACT_NOT_PRESENT,
            &[DATA_CONTRACT_NOT_PRESENT],
        )
        .await;

    // Exactly the price is enough, for exactly what is offered.
    setup
        .buys(buyer, &setup.owner, 1_000, 10_000, 10_000, NOW)
        .await;
    assert_eq!(setup.offer(&setup.owner, None), None);
}

/// A buyer that does not hold the price is refused as the buyer of a token direct purchase
/// is: without a fee, by check tx and by a block, for its balance. Nothing changes, the nonce
/// stays unused, and the same purchase goes through once the buyer holds the price.
#[tokio::test]
async fn should_refuse_a_buyer_that_cannot_pay_the_price() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let buyer = &setup.stranger;
    // One share at every credit there is: nobody holds that.
    setup
        .offers_for_sale(&setup.owner, Some((1, MAX_CREDITS)), NOW)
        .await;
    setup
        .refused_unpaid(
            buyer,
            purchase_item(
                setup.contract.id(),
                unused_nonce(buyer),
                setup.owner.id(),
                1,
                MAX_CREDITS,
            ),
            IDENTITY_INSUFFICIENT_BALANCE,
        )
        .await;

    // A price the buyer almost holds: one credit short of it.
    let price = 5_000_000_000;
    setup
        .offers_for_sale(&setup.owner, Some((1_000, price / 1_000)), NOW)
        .await;
    setup.set_credits(buyer, price - 1);
    setup
        .refused_unpaid(
            buyer,
            purchase_item(
                setup.contract.id(),
                unused_nonce(buyer),
                setup.owner.id(),
                1_000,
                price,
            ),
            IDENTITY_INSUFFICIENT_BALANCE,
        )
        .await;

    setup.set_credits(buyer, price + dash_to_credits!(1));
    setup
        .buys(buyer, &setup.owner, 1_000, price, price, NOW)
        .await;
}

/// The seller's price is what is charged. A seller that lowers it between the signing of a
/// purchase and its block makes the purchase cheaper; one that raises it above what the buyer
/// agreed to, withdraws the offer or sells the shares to somebody else has the waiting
/// purchase dropped by the mempool's recheck with the code a block gives, and refused with a
/// fee by a block that still holds it.
#[tokio::test]
async fn should_follow_the_offer_as_it_is_when_the_purchase_executes() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.owner;
    let buyer = &setup.stranger;
    setup.offers_for_sale(seller, Some((100, 10)), NOW).await;

    // Signed at 10 credits a share, executed at 7.
    let purchase = setup.purchase(buyer, seller, 100, 1_000).await;
    for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
        assert_eq!(
            setup.check_tx_codes(&purchase, level, version()),
            Vec::<u32>::new()
        );
    }
    setup.offers_for_sale(seller, Some((100, 7)), NOW).await;
    assert_eq!(
        setup.check_tx_codes(&purchase, CheckTxLevel::Recheck, version()),
        Vec::<u32>::new()
    );
    let transaction = setup.platform.drive.grove.start_transaction();
    let before = setup.ledger(Some(&transaction));
    let gas = setup.accepted(&purchase, NOW, &transaction);
    let after = setup.ledger(Some(&transaction));
    assert_eq!(
        after.balances[setup.index_of(buyer)],
        before.balances[setup.index_of(buyer)] - 700 - gas
    );
    assert_eq!(
        after.balances[setup.index_of(seller)],
        before.balances[setup.index_of(seller)] + 700
    );
    setup.commit(transaction);

    // Signed at 10, and the seller raises the price to 11, withdraws, or sells out.
    for (case, code) in [
        ("raised", FEE_SHARE_PURCHASE_PRICE_TOO_LOW),
        ("withdrawn", FEE_SHARE_OFFER_NOT_FOUND),
        ("used up", FEE_SHARE_OFFER_INSUFFICIENT),
    ] {
        setup.offers_for_sale(seller, Some((100, 10)), NOW).await;
        let item = purchase_item(
            setup.contract.id(),
            buyer.contract_nonce(),
            seller.id(),
            100,
            1_000,
        );
        let waiting = signed_batch(buyer, vec![item.clone()]).await;
        assert_eq!(
            setup.check_tx_codes(&waiting, CheckTxLevel::FirstTimeCheck, version()),
            Vec::<u32>::new(),
            "{case}"
        );
        match case {
            "raised" => setup.offers_for_sale(seller, Some((100, 11)), NOW).await,
            "withdrawn" => setup.offers_for_sale(seller, None, NOW).await,
            _ => setup.buys(&setup.partner_a, seller, 1, 10, 10, NOW).await,
        }
        // The same purchase, which `refused` signs again with the same nonce: dropped by the
        // recheck, and refused with a fee in a block.
        setup.refused(buyer, item, NOW, code, &[code]).await;
        if case != "withdrawn" {
            setup.offers_for_sale(seller, None, NOW).await;
        }
    }
}

/// What the shares earned before a sale stays with the seller, and what they earn afterwards
/// goes to the buyer: each claims exactly its shares of each fee at the time the fee arrived.
#[tokio::test]
async fn should_leave_what_was_earned_before_a_sale_with_the_seller() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.partner_a;
    let buyer = &setup.stranger;
    // 3 credits a share before the sale.
    setup.fill(3_000_000, None);
    setup.offers_for_sale(seller, Some((300_000, 2)), NOW).await;
    setup
        .buys(buyer, seller, 200_000, 400_000, 400_000, NOW)
        .await;
    assert_eq!(setup.holding(seller, None), held(100_000, 3, 900_000));
    assert_eq!(setup.holding(buyer, None), held(200_000, 3, 0));
    // 5 credits a share after it.
    setup.fill(5_000_000, None);
    assert_eq!(
        setup.owed(seller, 1_000_000, None),
        300_000 * 3 + 100_000 * 5
    );
    assert_eq!(setup.owed(buyer, 1_000_000, None), 200_000 * 5);

    for (actor, owed) in [(seller, 300_000 * 3 + 100_000 * 5), (buyer, 200_000 * 5)] {
        let claim = setup.claim(actor).await;
        let transaction = setup.platform.drive.grove.start_transaction();
        let balance_before = setup.credits(actor, Some(&transaction));
        let gas = setup.accepted(&claim, NOW, &transaction);
        assert_eq!(
            setup.credits(actor, Some(&transaction)),
            balance_before - gas + owed
        );
        setup.commit(transaction);
    }
    setup.assert_the_books_balance(1_000_000, 8_000_000, None);

    // The seller sells the rest with nothing unclaimed: its holding goes with its last share.
    setup
        .buys(buyer, seller, 100_000, 200_000, 200_000, NOW)
        .await;
    assert_eq!(setup.holding(seller, None), None);
    assert_eq!(setup.offer(seller, None), None);
    assert_eq!(setup.holding(buyer, None), held(300_000, 8, 0));
}

/// A seller that sells its last share with credits unclaimed keeps a holding without shares,
/// to claim them, and its offer is gone.
#[tokio::test]
async fn should_keep_the_holding_of_a_seller_left_with_credits_to_claim() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.partner_b;
    setup.fill(2_000_000, None);
    setup.offers_for_sale(seller, Some((100_000, 1)), NOW).await;
    setup
        .buys(&setup.owner, seller, 100_000, 100_000, 100_000, NOW)
        .await;
    assert_eq!(setup.holding(seller, None), held(0, 2, 200_000));
    assert_eq!(setup.offer(seller, None), None);
    assert_eq!(
        setup.holding(&setup.owner, None),
        held(700_000, 2, 1_200_000)
    );
    // It has no share left to offer.
    setup
        .refused(
            seller,
            set_price_item(setup.contract.id(), seller.contract_nonce(), Some((1, 1))),
            NOW,
            FEE_SHARE_HOLDING_INSUFFICIENT,
            &[],
        )
        .await;
}

/// Before the contract's `lockedUntil` no share is offered and none is sold, to the
/// millisecond: a sale is bound by the lock as a transfer is. A withdrawal moves nothing and
/// is allowed at any time.
#[tokio::test]
async fn should_offer_and_sell_no_share_before_the_time_the_contract_locks_them_until() {
    let setup = Setup::with_rules([600, 400, 0], Some(NOW + 10_000), [None, None, None]).await;
    let contract_id = setup.contract.id();
    let seller = &setup.owner;

    setup
        .refused(
            seller,
            set_price_item(contract_id, seller.contract_nonce(), Some((1, 5))),
            NOW + 9_999,
            FEE_SHARES_LOCKED,
            &[],
        )
        .await;
    // No transition makes an offer during the lock, so the withdrawal of one is of an offer
    // that is not there: that, and not the lock, is what refuses it.
    setup
        .refused(
            seller,
            set_price_item(contract_id, seller.contract_nonce(), None),
            NOW + 9_999,
            FEE_SHARE_OFFER_NOT_FOUND,
            &[],
        )
        .await;

    // An offer that is there during the lock, which only a write past the rules makes: a
    // purchase from it is refused for the lock one millisecond before its end, and the
    // seller may withdraw it.
    setup.write_offer(&setup.partner_a, 400, 5);
    setup
        .refused(
            &setup.stranger,
            purchase_item(
                contract_id,
                setup.stranger.contract_nonce(),
                setup.partner_a.id(),
                1,
                5,
            ),
            NOW + 9_999,
            FEE_SHARES_LOCKED,
            &[],
        )
        .await;
    setup
        .offers_for_sale(&setup.partner_a, None, NOW + 9_999)
        .await;

    // At the time itself both go through.
    setup
        .offers_for_sale(seller, Some((600, 5)), NOW + 10_000)
        .await;
    setup
        .buys(&setup.stranger, seller, 600, 3_000, 3_000, NOW + 10_000)
        .await;
    assert_eq!(setup.holding(&setup.stranger, None), held(600, 0, 0));
}

/// An original holder may offer what the release rule of its allocation has freed, to the
/// millisecond, and what it received from others on top. A share offered while it was free
/// and locked again by a transfer of other free shares is not sold: the seller's free shares
/// are judged again when a purchase executes.
#[tokio::test]
async fn should_hold_an_offer_and_a_purchase_to_the_release_rule_of_the_seller() {
    let rule = FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
        start: NOW + 1_000,
        first_release: NOW + 2_000,
        end: NOW + 5_000,
    });
    let setup = Setup::with_rules([600, 400, 0], None, [None, Some(rule), None]).await;
    let contract_id = setup.contract.id();
    let seller = &setup.partner_a;
    let buyer = &setup.stranger;
    let not_released = |shares: u32, time_ms: TimestampMillis| {
        setup.refused(
            seller,
            set_price_item(contract_id, seller.contract_nonce(), Some((shares, 3))),
            time_ms,
            FEE_SHARES_NOT_RELEASED,
            &[],
        )
    };

    // One millisecond before the first release: not one share.
    not_released(1, NOW + 1_999).await;
    // At the first release a quarter of the time has passed: 100 of the 400 are free.
    not_released(101, NOW + 2_000).await;
    setup
        .offers_for_sale(seller, Some((100, 3)), NOW + 2_000)
        .await;
    // The owner hands it 50 more, which no rule locks: 150 are free.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(&setup.owner, seller, 50, NOW + 2_000, &transaction)
        .await;
    setup.commit(transaction);
    not_released(151, NOW + 2_000).await;
    setup
        .offers_for_sale(seller, Some((150, 3)), NOW + 2_000)
        .await;

    // It transfers 100 of its 150 free shares away. It still holds 350, more than the 150 it
    // offers, but only 50 of them are free: the offer is lowered to those.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(seller, &setup.partner_b, 100, NOW + 2_000, &transaction)
        .await;
    setup.commit(transaction);
    assert_eq!(setup.holding(seller, None), held(350, 0, 0));
    assert_eq!(setup.offer(seller, None), offered(50, 3));
    setup
        .refused(
            buyer,
            purchase_item(contract_id, buyer.contract_nonce(), seller.id(), 51, 153),
            NOW + 2_000,
            FEE_SHARE_OFFER_INSUFFICIENT,
            &[FEE_SHARE_OFFER_INSUFFICIENT],
        )
        .await;
    setup.buys(buyer, seller, 50, 150, 150, NOW + 2_000).await;
    assert_eq!(setup.offer(seller, None), None);

    // It holds 300, all of them still locked at this time. No transition leaves an offer of
    // locked shares; one written past the rules sells none, and the mempool, which reads the
    // offer and not the release rule, leaves that to the block.
    setup.write_offer(seller, 10, 3);
    setup
        .refused(
            buyer,
            purchase_item(contract_id, buyer.contract_nonce(), seller.id(), 1, 3),
            NOW + 2_000,
            FEE_SHARES_NOT_RELEASED,
            &[],
        )
        .await;
    // At 3,500 the rule has freed 250 of the 400, so it locks 150 of the 300 it holds.
    not_released(151, NOW + 3_500).await;
    setup
        .offers_for_sale(seller, Some((150, 3)), NOW + 3_500)
        .await;
    // A purchase leaves the offer the free shares too: 50 of the 150 stay for sale.
    setup.buys(buyer, seller, 100, 300, 300, NOW + 3_500).await;
    assert_eq!(setup.offer(seller, None), offered(50, 3));
    assert_eq!(setup.holding(seller, None), held(200, 0, 0));
    assert_eq!(setup.holding(buyer, None), held(150, 0, 0));
    // The buyer has no allocation: what it bought is free at once.
    setup
        .offers_for_sale(buyer, Some((150, 9)), NOW + 3_500)
        .await;
}

/// An original holder that hands on the free shares it offers has nothing left to offer, though
/// it still holds as many shares, all of them locked: what it receives afterwards, and what its
/// rule frees later, is not for sale under the old offer.
#[tokio::test]
async fn should_not_sell_shares_received_or_released_after_the_offered_ones_were_given_away() {
    let rule = FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
        start: NOW + 1_000,
        first_release: NOW + 2_000,
        end: NOW + 5_000,
    });
    let setup = Setup::with_rules([600, 400, 0], None, [None, Some(rule), None]).await;
    let seller = &setup.partner_a;
    let buyer = &setup.stranger;
    setup
        .offers_for_sale(seller, Some((100, 3)), NOW + 2_000)
        .await;

    // The 100 free shares go, 300 locked ones stay, and 100 others come in.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(seller, &setup.partner_b, 100, NOW + 2_000, &transaction)
        .await;
    assert_eq!(setup.offer(seller, Some(&transaction)), None);
    setup
        .transfer_moving(&setup.owner, seller, 100, NOW + 2_000, &transaction)
        .await;
    setup.commit(transaction);
    assert_eq!(setup.holding(seller, None), held(400, 0, 0));

    for time_ms in [NOW + 2_000, NOW + 5_000] {
        setup
            .refused(
                buyer,
                purchase_item(
                    setup.contract.id(),
                    buyer.contract_nonce(),
                    seller.id(),
                    1,
                    3,
                ),
                time_ms,
                FEE_SHARE_OFFER_NOT_FOUND,
                &[FEE_SHARE_OFFER_NOT_FOUND],
            )
            .await;
    }
}

/// Purchases that each fit and together cost more than fits in 64 bits are refused by check tx
/// for the signer's balance, as any batch it cannot pay for, and not with an internal error.
#[tokio::test]
async fn should_refuse_a_batch_for_its_balance_when_its_prices_add_up_past_64_bits() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let buyer = &setup.stranger;
    // Room for the gas of an item below the most credits there are.
    let price = MAX_CREDITS - dash_to_credits!(1);
    let sellers = [&setup.owner, &setup.partner_a, &setup.partner_b];
    for seller in sellers {
        setup.offers_for_sale(seller, Some((1, price)), NOW).await;
    }
    let items = sellers
        .into_iter()
        .map(|seller| {
            purchase_item(
                setup.contract.id(),
                buyer.contract_nonce(),
                seller.id(),
                1,
                price,
            )
        })
        .collect();
    let batch = signed_batch(buyer, items).await;

    for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
        assert_eq!(
            setup.check_tx_codes(&batch, level, version()),
            vec![IDENTITY_INSUFFICIENT_BALANCE],
            "{level:?}"
        );
    }
}

/// An offer never covers more shares than its seller has free, which for an identity no rule
/// binds are all it holds: a transfer that leaves the seller with fewer shares than it offers
/// lowers the offer to what is left, and removes it with the last share. One that leaves enough leaves the offer alone.
#[tokio::test]
async fn should_lower_the_offer_of_a_sender_whose_transfer_leaves_fewer_shares() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.partner_a;
    setup.offers_for_sale(seller, Some((200_000, 4)), NOW).await;
    let setup = &setup;
    let transfer_of = |shares: u32| async move {
        let transaction = setup.platform.drive.grove.start_transaction();
        setup
            .transfer_moving(seller, &setup.stranger, shares, NOW, &transaction)
            .await;
        setup.commit(transaction);
    };

    // 300,000 held, 200,000 offered: 100,000 can go without touching the offer.
    transfer_of(100_000).await;
    assert_eq!(setup.offer(seller, None), offered(200_000, 4));
    // One more share, and the offer covers one share fewer, at the same price.
    transfer_of(1).await;
    assert_eq!(setup.holding(seller, None), held(199_999, 0, 0));
    assert_eq!(setup.offer(seller, None), offered(199_999, 4));
    transfer_of(199_998).await;
    assert_eq!(setup.offer(seller, None), offered(1, 4));
    // The last share takes the offer, and the holding, with it.
    transfer_of(1).await;
    assert_eq!(setup.offer(seller, None), None);
    assert_eq!(setup.holding(seller, None), None);
    // The recipient's offer is its own business: it has none.
    assert_eq!(setup.offer(&setup.stranger, None), None);
}

/// An old offer never applies to shares received later. A seller that offered everything it
/// held and then handed it all on has no offer left, so the shares it gets afterwards are not
/// for sale until it offers them; and one whose offer was lowered sells no more than that.
#[tokio::test]
async fn should_never_sell_shares_received_after_an_offer_under_that_offer() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    let seller = &setup.partner_b;
    let buyer = &setup.stranger;
    setup.offers_for_sale(seller, Some((100_000, 1)), NOW).await;

    // It hands 70,000 on, and gets 500,000 from the owner afterwards.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(seller, &setup.partner_a, 70_000, NOW, &transaction)
        .await;
    setup
        .transfer_moving(&setup.owner, seller, 500_000, NOW, &transaction)
        .await;
    setup.commit(transaction);
    assert_eq!(setup.holding(seller, None), held(530_000, 0, 0));
    // The offer is of the 30,000 it was left with, not of the 100,000 it once offered.
    assert_eq!(setup.offer(seller, None), offered(30_000, 1));
    setup
        .refused(
            buyer,
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                seller.id(),
                30_001,
                100_000,
            ),
            NOW,
            FEE_SHARE_OFFER_INSUFFICIENT,
            &[FEE_SHARE_OFFER_INSUFFICIENT],
        )
        .await;

    // It hands everything on: the offer is gone. Shares it receives after that are not for
    // sale at the old price, or at all.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(seller, &setup.partner_a, 530_000, NOW, &transaction)
        .await;
    assert_eq!(setup.offer(seller, Some(&transaction)), None);
    setup
        .transfer_moving(&setup.partner_a, seller, 900_000, NOW, &transaction)
        .await;
    setup.commit(transaction);
    assert_eq!(setup.holding(seller, None), held(900_000, 0, 0));
    assert_eq!(setup.offer(seller, None), None);
    setup
        .refused(
            buyer,
            purchase_item(contract_id, buyer.contract_nonce(), seller.id(), 1, 1),
            NOW,
            FEE_SHARE_OFFER_NOT_FOUND,
            &[FEE_SHARE_OFFER_NOT_FOUND],
        )
        .await;

    // The same through purchases: an offer bought up is gone, whatever the seller buys back.
    setup.offers_for_sale(seller, Some((900_000, 1)), NOW).await;
    setup
        .buys(buyer, seller, 900_000, 900_000, 900_000, NOW)
        .await;
    setup.offers_for_sale(buyer, Some((10, 2)), NOW).await;
    setup.buys(seller, buyer, 10, 20, 20, NOW).await;
    assert_eq!(setup.holding(seller, None), held(10, 0, 0));
    assert_eq!(setup.offer(seller, None), None);
}

/// Offers, purchases, transfers, claims and fees in a random order, some of them refused.
/// After every step the holdings add up to the declared total, no offer is above its seller's
/// shares or of no shares, the pot covers what the holdings are owed with less than one credit
/// a share to spare, what the pot ever took in is what is in it and what was paid out, and no
/// credit appears or disappears: the balances and the pot move by the gas alone.
#[tokio::test]
async fn should_keep_the_books_through_a_random_sequence_of_sales_transfers_claims_and_fees() {
    const TOTAL: u32 = 1_000;
    let setup = Setup::new([600, 300, 100]).await;
    let actors = setup.everyone();
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    let mut rng = StdRng::seed_from_u64(0x5a1e);
    let mut received: Credits = 0;
    // Accepted and refused, by kind: transfer, set price, withdrawal, purchase, claim.
    let mut accepted = [0u32; 5];
    let mut refused = [0u32; 5];

    for step in 0..260 {
        let before = setup.ledger(tx);
        let credits_before = setup.credits_in_trees(&transaction);
        let kind = rng.gen_range(0..6);
        let a = rng.gen_range(0..4);
        let b = (a + rng.gen_range(1..4)) % 4;
        let signer = actors[a];
        let other = actors[b];
        let held_shares = before.holdings[a].map_or(0, |holding| holding.shares);
        // Now and then one share more than the signer holds, which is refused.
        let shares_of_signer = if rng.gen_ratio(1, 6) {
            held_shares + 1
        } else {
            rng.gen_range(1..=held_shares.max(1))
        };
        let over = u32::from(rng.gen_ratio(1, 6));

        if kind == 5 {
            let credits = rng.gen_range(0..4_000u64);
            setup.fill(credits, tx);
            received += credits;
            assert_eq!(
                setup.credits_in_trees(&transaction),
                credits_before + credits
            );
        } else {
            let transition = match kind {
                0 => setup.transfer(signer, other.id(), shares_of_signer).await,
                1 => {
                    setup
                        .set_price(signer, Some((shares_of_signer, rng.gen_range(1..40u64))))
                        .await
                }
                2 => setup.set_price(signer, None).await,
                3 => {
                    let (shares, price) = match before.offers[b] {
                        Some(offer) => (
                            rng.gen_range(1..=offer.shares) + over,
                            offer.price_per_share,
                        ),
                        None => (1, 1),
                    };
                    let agreed = u64::from(shares) * price;
                    // Now and then one credit too few, and often more than the price.
                    let agreed = match rng.gen_range(0..6) {
                        0 => agreed.saturating_sub(1).max(u64::from(shares)),
                        1 | 2 => agreed + rng.gen_range(0..50),
                        _ => agreed,
                    };
                    setup.purchase(signer, other, shares, agreed).await
                }
                _ => setup.claim(signer).await,
            };
            let result = setup.process(&transition, NOW, &transaction);
            let gas = match &result {
                StateTransitionExecutionResult::SuccessfulExecution { .. } => {
                    accepted[kind] += 1;
                    gas(&result)
                }
                StateTransitionExecutionResult::PaidConsensusError { .. } => {
                    refused[kind] += 1;
                    let gas = gas(&result);
                    // A refusal changes nothing but the signer's balance.
                    let mut expected = before.clone();
                    expected.balances[a] -= gas;
                    assert_eq!(setup.ledger(tx), expected, "step {step}");
                    gas
                }
                other => panic!("step {step}: expected a paid result, got {other:?}"),
            };
            assert_eq!(
                credits_before - setup.credits_in_trees(&transaction),
                gas,
                "step {step}"
            );
        }

        let after = setup.ledger(tx);
        setup.assert_the_books_balance(TOTAL, received, tx);
        for (index, offer) in after.offers.iter().enumerate() {
            let Some(offer) = offer else {
                continue;
            };
            let held_shares = after.holdings[index].map_or(0, |holding| holding.shares);
            assert!(
                offer.shares >= 1 && offer.shares <= held_shares,
                "step {step}: identity {index} offers {} shares and holds {held_shares}",
                offer.shares
            );
            assert!(offer.price_per_share >= 1, "step {step}");
        }
    }

    // The sequence exercised every kind both ways.
    for (kind, name) in ["transfer", "set price", "withdrawal", "purchase", "claim"]
        .iter()
        .enumerate()
    {
        assert!(accepted[kind] >= 5, "{name}: accepted {accepted:?}");
        assert!(refused[kind] >= 2, "{name}: refused {refused:?}");
    }
}

/// A batch of several items of one contract: each sees what the ones before it left. A buyer
/// resells what it buys, a seller sets a price and lowers it, a holder transfers and offers
/// what is left, and two purchases share one offer.
#[tokio::test]
async fn should_let_each_item_of_a_batch_see_the_items_before_it() {
    let platform_version = version();
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    setup.fill(1_000_000, None);
    setup
        .offers_for_sale(&setup.owner, Some((100_000, 20)), NOW)
        .await;
    let setup = &setup;
    let run = |batch: StateTransition| async move {
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            assert_eq!(
                setup.check_tx_codes(&batch, level, platform_version),
                Vec::<u32>::new(),
                "check tx at {level:?}"
            );
        }
        let transaction = setup.platform.drive.grove.start_transaction();
        let credits_before = setup.credits_in_trees(&transaction);
        let result = setup
            .process_block(&[&batch], NOW, &transaction, platform_version)
            .remove(0);
        assert_success(&result);
        assert_eq!(
            credits_before - setup.credits_in_trees(&transaction),
            gas(&result)
        );
        setup.commit(transaction);
    };

    // Buy, then offer what was bought, which the buyer did not hold before the batch, and
    // buy again from what the first purchase left of the offer.
    let buyer = &setup.stranger;
    let balances_before = setup.ledger(None).balances;
    let batch = signed_batch(
        buyer,
        vec![
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                setup.owner.id(),
                60_000,
                1_200_000,
            ),
            set_price_item(contract_id, buyer.contract_nonce(), Some((60_000, 30))),
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                setup.owner.id(),
                40_000,
                800_000,
            ),
        ],
    )
    .await;
    run(batch).await;
    assert_eq!(setup.holding(buyer, None), held(100_000, 1, 0));
    assert_eq!(setup.offer(buyer, None), offered(60_000, 30));
    assert_eq!(setup.offer(&setup.owner, None), None);
    assert_eq!(setup.holding(&setup.owner, None), held(500_000, 1, 600_000));
    // The seller got the price of both purchases.
    assert_eq!(
        setup.credits(&setup.owner, None),
        balances_before[setup.index_of(&setup.owner)] + 2_000_000
    );

    // Set a price, then lower it.
    let seller = &setup.partner_a;
    let batch = signed_batch(
        seller,
        vec![
            set_price_item(contract_id, seller.contract_nonce(), Some((300_000, 10))),
            set_price_item(contract_id, seller.contract_nonce(), Some((300_000, 4))),
        ],
    )
    .await;
    run(batch).await;
    assert_eq!(setup.offer(seller, None), offered(300_000, 4));

    // Transfer, then offer exactly what the transfer left; then transfer again, which lowers
    // the offer just made.
    let holder = &setup.partner_b;
    let batch = signed_batch(
        holder,
        vec![
            share_item(
                contract_id,
                holder.contract_nonce(),
                setup.partner_a.id(),
                60_000,
            ),
            set_price_item(contract_id, holder.contract_nonce(), Some((40_000, 5))),
            share_item(
                contract_id,
                holder.contract_nonce(),
                setup.partner_a.id(),
                15_000,
            ),
        ],
    )
    .await;
    run(batch).await;
    assert_eq!(setup.holding(holder, None), held(25_000, 1, 100_000));
    assert_eq!(setup.offer(holder, None), offered(25_000, 5));

    // Two purchases of one offer, which together take all of it.
    let buyer = &setup.owner;
    let batch = signed_batch(
        buyer,
        vec![
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                holder.id(),
                10_000,
                50_000,
            ),
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                holder.id(),
                15_000,
                75_000,
            ),
        ],
    )
    .await;
    run(batch).await;
    assert_eq!(setup.offer(holder, None), None);
    assert_eq!(setup.holding(holder, None), held(0, 1, 100_000));
    setup.assert_the_books_balance(1_000_000, 1_000_000, None);
}

/// A batch whose last item is refused changes nothing but the signer's balance and the nonce
/// of its first item: the shares, the offers and the credits the items before it moved are
/// all back where they were.
#[tokio::test]
async fn should_leave_nothing_changed_by_a_batch_whose_last_item_is_refused() {
    let platform_version = version();
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    setup.fill(1_000_000, None);
    setup
        .offers_for_sale(&setup.owner, Some((50_000, 20)), NOW)
        .await;

    let buyer = &setup.stranger;
    let holder = &setup.partner_b;
    let cases: Vec<(&Actor, Vec<BatchedTransition>, u32)> = vec![
        // Two purchases that together ask for more than is offered: the mempool, which reads
        // the offer as it is committed, admits both.
        (
            buyer,
            vec![
                purchase_item(
                    contract_id,
                    buyer.contract_nonce(),
                    setup.owner.id(),
                    30_000,
                    600_000,
                ),
                purchase_item(
                    contract_id,
                    buyer.contract_nonce(),
                    setup.owner.id(),
                    30_000,
                    600_000,
                ),
            ],
            FEE_SHARE_OFFER_INSUFFICIENT,
        ),
        // A transfer, then an offer of more than the transfer left.
        (
            holder,
            vec![
                share_item(
                    contract_id,
                    holder.contract_nonce(),
                    setup.partner_a.id(),
                    60_000,
                ),
                set_price_item(contract_id, holder.contract_nonce(), Some((40_001, 5))),
            ],
            FEE_SHARE_HOLDING_INSUFFICIENT,
        ),
        // An offer, then its withdrawal, then the withdrawal of an offer that is gone.
        (
            holder,
            vec![
                set_price_item(contract_id, holder.contract_nonce(), Some((1, 5))),
                set_price_item(contract_id, holder.contract_nonce(), None),
                set_price_item(contract_id, holder.contract_nonce(), None),
            ],
            FEE_SHARE_OFFER_NOT_FOUND,
        ),
    ];
    for (signer, items, code) in cases {
        let last = items.len() - 1;
        let first_nonce = match &items[0] {
            BatchedTransition::Share(share) => share.identity_contract_nonce(),
            other => panic!("expected a share item, got {other:?}"),
        };
        let batch = signed_batch(signer, items).await;
        assert_eq!(
            setup.check_tx_codes(&batch, CheckTxLevel::FirstTimeCheck, &platform_version),
            Vec::<u32>::new()
        );
        let transaction = setup.platform.drive.grove.start_transaction();
        let tx = Some(&transaction);
        let before = setup.ledger(tx);
        let credits_before = setup.credits_in_trees(&transaction);

        let result = setup
            .process_block(&[&batch], NOW, &transaction, &platform_version)
            .remove(0);

        let StateTransitionExecutionResult::PaidConsensusError {
            error, item_index, ..
        } = &result
        else {
            panic!("expected a paid refusal, got {result:?}");
        };
        assert_eq!(error.code(), code);
        assert_eq!(*item_index, Some(last as u32));
        let gas = gas(&result);
        let mut expected = before;
        expected.balances[setup.index_of(signer)] -= gas;
        assert_eq!(setup.ledger(tx), expected);
        assert_eq!(credits_before - setup.credits_in_trees(&transaction), gas);
        // The first item's nonce is used, so the batch cannot be sent again.
        let nonce = setup.contract_nonce(signer, contract_id, tx);
        assert_eq!(nonce & IDENTITY_NONCE_VALUE_FILTER, first_nonce);
        setup.commit(transaction);
    }
}

/// Fee shares exist from protocol version 16. On every protocol version before it a batch
/// carrying a `setPrice` or a purchase is refused without a fee, by check tx and by a block,
/// and changes nothing: what released software, which cannot decode the item, gives. Protocol
/// version 16 takes the same bytes and judges them: here the contract does not exist, which
/// the signer pays for.
#[tokio::test]
async fn should_refuse_the_sale_as_not_active_before_protocol_version_16_and_take_it_from_16() {
    for protocol_version in 1..=PlatformVersion::latest().protocol_version {
        let active = protocol_version >= 16;
        let platform_version = PlatformVersion::get(protocol_version).expect("known version");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let signer = Actor::new(&mut platform, 41);
        let contract_id = Identifier::from([0x7c; 32]);
        let state = platform.state.load();
        let balance = |transaction: Option<&Transaction<'_>>| {
            platform
                .drive
                .fetch_identity_balance(signer.id().to_buffer(), transaction, platform_version)
                .expect("expected to fetch the balance")
        };
        let balance_before = balance(None);

        for item in [
            set_price_item(contract_id, 1, Some((5, 5))),
            set_price_item(contract_id, 1, None),
            purchase_item(contract_id, 1, Identifier::from([0x7d; 32]), 5, 25),
        ] {
            let raw = signed_batch(&signer, vec![item])
                .await
                .serialize_to_bytes()
                .expect("expected to serialize");
            for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };
                let codes: Vec<u32> = platform
                    .check_tx(&raw, level, &platform_ref, platform_version)
                    .expect("expected to check tx")
                    .errors
                    .iter()
                    .map(|error| error.code())
                    .collect();
                assert_eq!(
                    codes,
                    if active {
                        vec![DATA_CONTRACT_NOT_PRESENT]
                    } else {
                        vec![NOT_ACTIVE]
                    },
                    "protocol version {protocol_version}, {level:?}"
                );
            }

            let transaction = platform.drive.grove.start_transaction();
            let result = platform
                .platform
                .process_raw_state_transitions(
                    &[raw],
                    &state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process the state transition")
                .into_execution_results()
                .remove(0);

            if active {
                assert_paid_with_code(&result, DATA_CONTRACT_NOT_PRESENT);
                assert!(balance(Some(&transaction)) < balance_before);
                continue;
            }
            assert_unpaid_with_code(&result, NOT_ACTIVE);
            assert_eq!(balance(Some(&transaction)), balance_before);
            assert_eq!(
                platform
                    .drive
                    .fetch_identity_contract_nonce(
                        signer.id().to_buffer(),
                        contract_id.to_buffer(),
                        true,
                        Some(&transaction),
                        platform_version,
                    )
                    .expect("expected to fetch the contract nonce"),
                None
            );
        }
    }
}

/// The least balance check tx admits pays for the block, on arrival and on recheck: for an
/// offer, for a withdrawal, for a purchase by an identity that gets a new holding, which costs
/// storage, and by one that holds shares, and for a transfer that lowers the sender's offer.
/// The price of a purchase is part of what the buyer has to hold.
#[tokio::test]
async fn should_admit_nothing_in_check_tx_that_its_signer_cannot_pay_for_in_the_block() {
    #[derive(Debug, Clone, Copy)]
    enum Case {
        Offer,
        Withdrawal,
        PurchaseByANewcomer,
        PurchaseByAHolder,
        TransferLoweringAnOffer,
    }
    const PRICE: Credits = 300_000 * 11;
    for case in [
        Case::Offer,
        Case::Withdrawal,
        Case::PurchaseByANewcomer,
        Case::PurchaseByAHolder,
        Case::TransferLoweringAnOffer,
    ] {
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            let setup = Setup::new([600_000, 300_000, 100_000]).await;
            setup.fill(5_000_000, None);
            let (signer, transition, price) = match case {
                Case::Offer => (
                    &setup.owner,
                    setup.set_price(&setup.owner, Some((600_000, 11))).await,
                    0,
                ),
                Case::Withdrawal => {
                    setup
                        .offers_for_sale(&setup.owner, Some((600_000, 11)), NOW)
                        .await;
                    (&setup.owner, setup.set_price(&setup.owner, None).await, 0)
                }
                Case::PurchaseByANewcomer | Case::PurchaseByAHolder => {
                    setup
                        .offers_for_sale(&setup.owner, Some((300_000, 11)), NOW)
                        .await;
                    let buyer = if matches!(case, Case::PurchaseByANewcomer) {
                        &setup.stranger
                    } else {
                        &setup.partner_a
                    };
                    (
                        buyer,
                        // It agrees to more than the price: the price is what it must hold.
                        setup
                            .purchase(buyer, &setup.owner, 300_000, PRICE + 1_000_000)
                            .await,
                        PRICE,
                    )
                }
                Case::TransferLoweringAnOffer => {
                    setup
                        .offers_for_sale(&setup.owner, Some((600_000, 11)), NOW)
                        .await;
                    (
                        &setup.owner,
                        setup
                            .transfer(&setup.owner, setup.stranger.id(), 100_000)
                            .await,
                        0,
                    )
                }
            };
            let admitted = |balance: Credits| {
                setup.set_credits(signer, balance);
                setup
                    .check_tx_codes(&transition, level, version())
                    .is_empty()
            };

            let (mut refused, mut enough) = (0, setup.credits(signer, None));
            assert!(admitted(enough), "{case:?}, {level:?}");
            while enough - refused > 1 {
                let middle = refused + (enough - refused) / 2;
                if admitted(middle) {
                    enough = middle;
                } else {
                    refused = middle;
                }
            }
            assert!(
                refused >= price,
                "{case:?}, {level:?}: admitted with {enough} credits, less than the price"
            );
            assert!(refused > 0, "{case:?}: check tx admits it for nothing");

            setup.set_credits(signer, enough);
            let transaction = setup.platform.drive.grove.start_transaction();
            let result = setup.process(&transition, NOW, &transaction);
            assert!(
                matches!(
                    result,
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                ),
                "{case:?}, {level:?}: admitted with {enough} credits and the block answered \
                 {result:?}"
            );
            let spent = gas(&result) + price;
            assert!(
                spent <= enough,
                "{case:?}, {level:?}: {spent} spent of {enough}"
            );
            assert_eq!(
                setup.credits(signer, Some(&transaction)),
                enough - spent,
                "{case:?}, {level:?}"
            );
        }
    }
}

/// What check tx reserves follows the action it built: an allowance for the one read of a
/// `setPrice` that was not judged, and for each of the four reads of a purchase beyond the
/// offer, which check tx reads itself; nothing for an action whose reads are billed already.
/// Each kind follows the generation of its own state rules.
#[tokio::test]
async fn should_reserve_the_reads_of_the_sale_items_whose_state_was_not_read() {
    let contract_id = Identifier::from([1; 32]);
    let BatchedTransition::Share(ShareTransition::SetPrice(set_price)) =
        set_price_item(contract_id, 1, Some((5, 5)))
    else {
        unreachable!()
    };
    let BatchedTransition::Share(ShareTransition::Purchase(purchase)) =
        purchase_item(contract_id, 1, Identifier::from([2; 32]), 5, 25)
    else {
        unreachable!()
    };
    let batch_of = |action: ShareTransitionAction| {
        StateTransitionAction::BatchAction(BatchTransitionAction::V0(BatchTransitionActionV0 {
            owner_id: Identifier::from([3; 32]),
            transitions: vec![BatchedTransitionAction::ShareAction(action)],
            ..Default::default()
        }))
    };
    let allowance = version()
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    let settlement = FeeSharePurchaseSettlement {
        seller: FeeShareHoldingAfterTransfer::Removed,
        buyer: ContractFeeShareHolding::new_allocated(5),
        offer: FeeShareOfferChange::Removed,
        price: 25,
    };

    for (unread, read, reads) in [
        (
            ShareTransitionAction::SetPriceAction(
                ShareSetPriceTransitionAction::from_borrowed_transition_for_estimation(&set_price),
            ),
            ShareTransitionAction::SetPriceAction(
                ShareSetPriceTransitionAction::from_borrowed_transition_judged_against_state(
                    &set_price,
                ),
            ),
            1,
        ),
        (
            ShareTransitionAction::PurchaseAction(
                SharePurchaseTransitionAction::from_borrowed_transition_for_estimation(
                    &purchase, 25,
                ),
            ),
            ShareTransitionAction::PurchaseAction(
                SharePurchaseTransitionAction::from_borrowed_transition_with_settlement(
                    &purchase, settlement,
                ),
            ),
            4,
        ),
    ] {
        let reserved = share_transition_reservation(&batch_of(unread.clone()), version())
            .expect("expected a reservation");
        assert!(reserved.billed.is_empty());
        assert_eq!(reserved.bounds.len(), reads);
        assert!(reserved.bounds.iter().all(|operation| matches!(
            operation,
            ValidationOperation::PrecalculatedOperation(fee) if fee.processing_fee == allowance
        )));
        assert_eq!(
            share_transition_reservation(&batch_of(read), version())
                .expect("expected a reservation"),
            CheckTxReservation::default()
        );

        let mut unknown = PlatformVersion::latest().clone();
        let generations = &mut unknown
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition;
        generations.share_set_price_transition_state_validation = Some(1);
        generations.share_purchase_transition_state_validation = Some(1);
        assert!(matches!(
            share_transition_reservation(&batch_of(unread), &unknown),
            Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                received: 1,
                ..
            }))
        ));
    }
}

/// The proof of a `setPrice` shows the signer's offer, or that it has none, leads to the root
/// hash of the state, and is the affected state, with the signer's balance beside it. A
/// verifier holding the contract as it was before it declared fee shares reads the same key.
#[tokio::test]
async fn should_prove_the_offer_a_set_price_leaves() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.owner;
    let set_price = setup.set_price(seller, Some((200_000, 1_000))).await;
    // The state before it, as a client waiting for it is shown.
    let proof_before = setup.prove(&set_price, version());
    let root_hash_before = setup.root_hash();
    let transaction = setup.platform.drive.grove.start_transaction();
    setup.accepted(&set_price, NOW, &transaction);
    setup.commit(transaction);

    let proof = setup.prove(&set_price, version());
    let mut without_fee_shares = setup.contract.clone();
    without_fee_shares.set_config(without_fee_shares.config().clone().with_fee_shares(None));
    for contract in [&setup.contract, &without_fee_shares] {
        let (root_hash, outcome) = setup
            .verify(&set_price, &proof, contract, version())
            .expect("expected the proof to verify");
        assert_eq!(root_hash, setup.root_hash());
        assert!(!outcome.is_execution_proved());
        assert_eq!(outcome.owner_balance(), Some(setup.credits(seller, None)));
        assert_eq!(
            outcome.into_result(),
            StateTransitionProofResult::VerifiedContractFeeShareOffer(ContractFeeShareOfferState {
                contract_id: setup.contract.id(),
                seller_id: seller.id(),
                offer: offered(200_000, 1_000),
            })
        );
    }

    // The same transition, read from the proof of the block before it: no offer.
    assert!(
        Drive::state_transition_prior_state_is_readable(&set_price, version())
            .expect("expected an answer")
    );
    let known_contracts = setup.known_contracts(&setup.contract);
    let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
        &set_price,
        &BlockInfo::default(),
        &proof_before,
        &|id| Ok(known_contracts.get(id).cloned().map(Arc::new)),
        version(),
        version(),
    )
    .expect("expected the proof of the state before to verify")
    .expect("expected the state before a set price to be read");
    assert_eq!(root_hash, root_hash_before);
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result() else {
        panic!("expected the entries of the batch");
    };
    assert_eq!(state.items.len(), 1);
    assert_eq!(state.items[0].kind, BatchItemKind::ShareSetPrice);
    assert_eq!(state.items[0].entries.len(), 1);
    assert_eq!(
        state.items[0].entries[0].key,
        StateKey::FeeShareOffer {
            contract_id: setup.contract.id(),
            identity_id: seller.id(),
        }
    );
    assert_eq!(state.items[0].entries[0].state, EntryState::Absent);

    // The withdrawal proves the offer gone.
    let withdrawal = setup.set_price(seller, None).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    setup.accepted(&withdrawal, NOW, &transaction);
    setup.commit(transaction);
    let proof = setup.prove(&withdrawal, version());
    let (root_hash, outcome) = setup
        .verify(&withdrawal, &proof, &setup.contract, version())
        .expect("expected the proof to verify");
    assert_eq!(root_hash, setup.root_hash());
    assert_eq!(
        outcome.into_result(),
        StateTransitionProofResult::VerifiedContractFeeShareOffer(ContractFeeShareOfferState {
            contract_id: setup.contract.id(),
            seller_id: seller.id(),
            offer: None,
        })
    );
}

/// The proof of a purchase shows both holdings, the seller's offer and both balances, leads to
/// the root hash of the state, and is the affected state. The state before the block is read
/// from the same keys.
#[tokio::test]
async fn should_prove_the_holdings_the_offer_and_the_balances_of_a_purchase() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    setup.fill(2_000_000, None);
    let seller = &setup.owner;
    let buyer = &setup.stranger;
    setup
        .offers_for_sale(seller, Some((200_000, 1_000)), NOW)
        .await;
    let purchase = setup.purchase(buyer, seller, 50_000, 60_000_000).await;
    let proof_before = setup.prove(&purchase, version());
    let root_hash_before = setup.root_hash();
    let balances_before = setup.ledger(None).balances;
    let transaction = setup.platform.drive.grove.start_transaction();
    setup.accepted(&purchase, NOW, &transaction);
    setup.commit(transaction);

    let proof = setup.prove(&purchase, version());
    let mut without_fee_shares = setup.contract.clone();
    without_fee_shares.set_config(without_fee_shares.config().clone().with_fee_shares(None));
    for contract in [&setup.contract, &without_fee_shares] {
        let (root_hash, outcome) = setup
            .verify(&purchase, &proof, contract, version())
            .expect("expected the proof to verify");
        assert_eq!(root_hash, setup.root_hash());
        assert!(!outcome.is_execution_proved());
        assert_eq!(outcome.owner_balance(), Some(setup.credits(buyer, None)));
        assert_eq!(
            outcome.into_result(),
            StateTransitionProofResult::VerifiedContractFeeSharePurchase(
                ContractFeeSharePurchaseState {
                    contract_id: setup.contract.id(),
                    buyer_id: buyer.id(),
                    buyer_holding: held(50_000, 2, 0),
                    buyer_balance: setup.credits(buyer, None),
                    seller_id: seller.id(),
                    seller_holding: held(550_000, 2, 1_200_000),
                    seller_offer: offered(150_000, 1_000),
                    seller_balance: Some(setup.credits(seller, None)),
                }
            )
        );
    }
    assert_eq!(
        setup.credits(seller, None),
        balances_before[setup.index_of(seller)] + 50_000_000
    );

    // The state before the block: the seller's holding and offer as they were, the buyer
    // without a holding, and both balances.
    assert!(
        Drive::state_transition_prior_state_is_readable(&purchase, version())
            .expect("expected an answer")
    );
    let known_contracts = setup.known_contracts(&setup.contract);
    let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
        &purchase,
        &BlockInfo::default(),
        &proof_before,
        &|id| Ok(known_contracts.get(id).cloned().map(Arc::new)),
        version(),
        version(),
    )
    .expect("expected the proof of the state before to verify")
    .expect("expected the state before a purchase to be read");
    assert_eq!(root_hash, root_hash_before);
    assert_eq!(
        outcome.owner_balance(),
        Some(balances_before[setup.index_of(buyer)])
    );
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result() else {
        panic!("expected the entries of the batch");
    };
    assert_eq!(state.items.len(), 1);
    assert_eq!(state.items[0].kind, BatchItemKind::SharePurchase);
    let contract_id = setup.contract.id();
    let state_of = |key: StateKey| {
        state.items[0]
            .entries
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| &entry.state)
            .unwrap_or_else(|| panic!("expected an entry for {key:?}"))
    };
    assert_eq!(state.items[0].entries.len(), 5);
    assert_eq!(
        state_of(StateKey::FeeShareHolding {
            contract_id,
            identity_id: seller.id(),
        }),
        &EntryState::Value(StateValue::FeeShareHolding(
            held(600_000, 0, 0).expect("a holding")
        ))
    );
    assert_eq!(
        state_of(StateKey::FeeShareHolding {
            contract_id,
            identity_id: buyer.id(),
        }),
        &EntryState::Absent
    );
    assert_eq!(
        state_of(StateKey::FeeShareOffer {
            contract_id,
            identity_id: seller.id(),
        }),
        &EntryState::Value(StateValue::FeeShareOffer(
            offered(200_000, 1_000).expect("an offer")
        ))
    );
    for actor in [seller, buyer] {
        assert_eq!(
            state_of(StateKey::IdentityCreditBalance {
                identity_id: actor.id(),
            }),
            &EntryState::Value(StateValue::Credits(balances_before[setup.index_of(actor)]))
        );
    }
}

/// The proof of a transfer shows the sender's offer beside the two holdings: lowered when the
/// transfer left the sender with fewer shares than it offered, and gone with its last share.
#[tokio::test]
async fn should_prove_the_offer_a_transfer_leaves_its_sender_with() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let sender = &setup.partner_b;
    setup.offers_for_sale(sender, Some((100_000, 6)), NOW).await;
    for (shares, sender_holding, sender_offer, recipient_holding) in [
        (
            70_000,
            held(30_000, 0, 0),
            offered(30_000, 6),
            held(70_000, 0, 0),
        ),
        (30_000, None, None, held(100_000, 0, 0)),
    ] {
        let transfer = setup.transfer(sender, setup.stranger.id(), shares).await;
        let transaction = setup.platform.drive.grove.start_transaction();
        setup.accepted(&transfer, NOW, &transaction);
        setup.commit(transaction);
        let proof = setup.prove(&transfer, version());
        let (root_hash, outcome) = setup
            .verify(&transfer, &proof, &setup.contract, version())
            .expect("expected the proof to verify");
        assert_eq!(root_hash, setup.root_hash());
        assert_eq!(outcome.owner_balance(), Some(setup.credits(sender, None)));
        assert_eq!(
            outcome.into_result(),
            StateTransitionProofResult::VerifiedContractFeeShareTransfer(
                ContractFeeShareTransferState {
                    contract_id: setup.contract.id(),
                    sender_id: sender.id(),
                    sender_holding,
                    sender_offer,
                    recipient_id: setup.stranger.id(),
                    recipient_holding,
                }
            )
        );
    }
}

/// A proof with any one byte changed does not verify to the same state and result, the proof
/// of one item is not the proof of another, and a proof in the envelope a reader of fee share
/// items never took is refused before GroveDB reads it.
#[tokio::test]
async fn should_not_verify_a_tampered_proof_of_a_sale_or_the_proof_of_another_item() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.owner;
    let buyer = &setup.stranger;
    let set_price = setup.set_price(seller, Some((200_000, 1_000))).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    setup.accepted(&set_price, NOW, &transaction);
    setup.commit(transaction);
    let purchase = setup.purchase(buyer, seller, 50_000, 50_000_000).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    setup.accepted(&purchase, NOW, &transaction);
    setup.commit(transaction);

    let other_set_price = setup.set_price(&setup.partner_a, Some((1, 1))).await;
    let other_purchase = setup
        .purchase(buyer, &setup.partner_a, 50_000, 50_000_000)
        .await;
    let v0_envelope =
        bincode::encode_to_vec(0u32, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    for (transition, other) in [(&set_price, &other_set_price), (&purchase, &other_purchase)] {
        let proof = setup.prove(transition, version());
        let (root_hash, outcome) = setup
            .verify(transition, &proof, &setup.contract, version())
            .expect("expected the proof to verify");
        let result = outcome.into_result();

        for position in 0..proof.len() {
            let mut tampered = proof.clone();
            tampered[position] ^= 0x01;
            match setup.verify(transition, &tampered, &setup.contract, version()) {
                Err(_) => {}
                Ok((tampered_root_hash, outcome)) => assert!(
                    tampered_root_hash != root_hash || outcome.into_result() != result,
                    "the proof verifies to the same state with byte {position} flipped"
                ),
            }
        }

        // A protocol version without fee shares verifies no such item, however it was built.
        assert!(matches!(
            setup.verify(
                transition,
                &proof,
                &setup.contract,
                PlatformVersion::get(15).expect("expected protocol version 15")
            ),
            Err(drive::error::Error::Drive(
                drive::error::drive::DriveError::VersionNotActive { .. }
            ))
        ));
        // An item of another seller names other keys, which this proof does not hold.
        assert!(setup
            .verify(other, &proof, &setup.contract, version())
            .is_err());
        // The proof of the other kind of item is of other keys too.
        // A verifier that does not know the contract is told so.
        let unknown =
            get_data_contract_fixture(None, 0, version().protocol_version).data_contract_owned();
        assert!(setup
            .verify(transition, &proof, &unknown, version())
            .is_err());
        // A V0 envelope, and bytes that are no envelope at all.
        for refused in [v0_envelope.as_slice(), &[]] {
            assert!(setup
                .verify(transition, refused, &setup.contract, version())
                .is_err());
        }
    }
    let purchase_proof = setup.prove(&purchase, version());
    assert!(setup
        .verify(&set_price, &purchase_proof, &setup.contract, version())
        .is_err());
}

/// The proof of a batch of several items is the state each item's keys are left in: the offer
/// of a `setPrice`, and the holdings, the offer and the balances of a purchase, read once from
/// one proof.
#[tokio::test]
async fn should_prove_what_a_batch_of_sale_items_leaves() {
    let platform_version = version();
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    setup
        .offers_for_sale(&setup.owner, Some((100_000, 20)), NOW)
        .await;
    let buyer = &setup.stranger;
    let batch = signed_batch(
        buyer,
        vec![
            purchase_item(
                contract_id,
                buyer.contract_nonce(),
                setup.owner.id(),
                60_000,
                1_200_000,
            ),
            set_price_item(contract_id, buyer.contract_nonce(), Some((60_000, 30))),
        ],
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(
        &setup
            .process_block(&[&batch], NOW, &transaction, &platform_version)
            .remove(0),
    );
    setup.commit(transaction);

    let proof = setup.prove(&batch, &platform_version);
    let (root_hash, outcome) = setup
        .verify(&batch, &proof, &setup.contract, &platform_version)
        .expect("expected the proof to verify");
    assert_eq!(root_hash, setup.root_hash());
    assert!(!outcome.is_execution_proved());
    assert_eq!(outcome.owner_balance(), Some(setup.credits(buyer, None)));
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result() else {
        panic!("expected the final state of the batch");
    };
    assert_eq!(state.items.len(), 2);
    assert_eq!(state.items[0].kind, BatchItemKind::SharePurchase);
    assert_eq!(state.items[1].kind, BatchItemKind::ShareSetPrice);
    let state_of = |item: usize, key: StateKey| {
        state.items[item]
            .entries
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| &entry.state)
            .unwrap_or_else(|| panic!("expected an entry for {key:?}"))
    };
    assert_eq!(state.items[0].entries.len(), 5);
    assert_eq!(
        state_of(
            0,
            StateKey::FeeShareHolding {
                contract_id,
                identity_id: buyer.id(),
            }
        ),
        &EntryState::Value(StateValue::FeeShareHolding(
            held(60_000, 0, 0).expect("a holding")
        ))
    );
    assert_eq!(
        state_of(
            0,
            StateKey::FeeShareOffer {
                contract_id,
                identity_id: setup.owner.id(),
            }
        ),
        &EntryState::Value(StateValue::FeeShareOffer(
            offered(40_000, 20).expect("an offer")
        ))
    );
    assert_eq!(
        state_of(
            0,
            StateKey::IdentityCreditBalance {
                identity_id: setup.owner.id(),
            }
        ),
        &EntryState::Value(StateValue::Credits(setup.credits(&setup.owner, None)))
    );
    assert_eq!(state.items[1].entries.len(), 1);
    assert_eq!(
        state_of(
            1,
            StateKey::FeeShareOffer {
                contract_id,
                identity_id: buyer.id(),
            }
        ),
        &EntryState::Value(StateValue::FeeShareOffer(
            offered(60_000, 30).expect("an offer")
        ))
    );
}

/// The sale is signed for as the token transitions of the same kind are: a CRITICAL key signs
/// it, and the MASTER key of the same identity is refused, without a fee, before anything is
/// read.
#[tokio::test]
async fn should_refuse_a_sale_item_signed_with_the_master_key() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    setup
        .offers_for_sale(&setup.partner_a, Some((1, 1)), NOW)
        .await;
    let signer = &setup.owner;
    let master_key = signer
        .identity
        .public_keys()
        .get(&0)
        .expect("expected the master key")
        .clone();
    for item in [
        set_price_item(setup.contract.id(), unused_nonce(signer), Some((1, 1))),
        purchase_item(
            setup.contract.id(),
            unused_nonce(signer),
            setup.partner_a.id(),
            1,
            1,
        ),
    ] {
        let transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
            owner_id: signer.id(),
            transitions: vec![item],
            user_fee_increase: 0,
            signature_public_key_id: master_key.id(),
            signature: Default::default(),
        })
        .into();
        let transition = signed_with(transition, &signer.signer, &master_key).await;
        let transaction = setup.platform.drive.grove.start_transaction();
        let before = setup.ledger(Some(&transaction));

        let result = setup.process(&transition, NOW, &transaction);

        assert_unpaid_with_code(&result, INVALID_SIGNATURE_PUBLIC_KEY_SECURITY_LEVEL);
        assert_eq!(setup.ledger(Some(&transaction)), before);
    }
}

/// An identity whose signing key is stored with a budget of credits, registered beside the
/// four of `setup`.
struct BudgetedBuyer {
    identity: Identity,
    signer: SimpleSigner,
    key: IdentityPublicKey,
}

impl BudgetedBuyer {
    fn new(setup: &Setup, budget: Credits) -> Self {
        let (mut identity, signer, key) =
            setup_identity_without_adding_it(977, dash_to_credits!(10));
        identity.add_public_key(key.clone().with_limits(Some(budget), None));
        setup
            .platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                version(),
            )
            .expect("expected to add the identity");
        Self {
            identity,
            signer,
            key,
        }
    }

    async fn purchase(
        &self,
        setup: &Setup,
        nonce: IdentityNonce,
        seller: &Actor,
        shares: u32,
        total_agreed_price: Credits,
    ) -> StateTransition {
        let transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
            owner_id: self.identity.id(),
            transitions: vec![purchase_item(
                setup.contract.id(),
                nonce,
                seller.id(),
                shares,
                total_agreed_price,
            )],
            user_fee_increase: 0,
            signature_public_key_id: self.key.id(),
            signature: Default::default(),
        })
        .into();
        signed_with(transition, &self.signer, &self.key).await
    }

    fn remaining_budget(&self, setup: &Setup, transaction: Option<&Transaction<'_>>) -> Credits {
        setup
            .platform
            .drive
            .fetch_identity_key_remaining_budget(
                self.identity.id().to_buffer(),
                self.key.id(),
                transaction,
                version(),
            )
            .expect("expected to fetch the remaining budget")
            .expect("expected a budget")
    }

    fn balance(&self, setup: &Setup, transaction: Option<&Transaction<'_>>) -> Credits {
        setup
            .platform
            .drive
            .fetch_identity_balance(self.identity.id().to_buffer(), transaction, version())
            .expect("expected to fetch the balance")
            .expect("expected a balance")
    }
}

/// The price of a purchase counts against the credit budget of the key that signs it, as the
/// price of a token direct purchase does: a price the budget does not cover is refused
/// without a fee, and an accepted purchase takes its price and its fee out of the budget.
#[tokio::test]
async fn should_count_the_price_of_a_purchase_against_the_budget_of_the_signing_key() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let seller = &setup.owner;
    setup
        .offers_for_sale(seller, Some((1_000, 1_000_000)), NOW)
        .await;
    // A budget of 5,000,000,000 credits: five shares cost exactly that, which leaves nothing
    // for the fee.
    let budget = 5_000_000_000;
    let buyer = BudgetedBuyer::new(&setup, budget);
    assert_eq!(buyer.remaining_budget(&setup, None), budget);

    let over = buyer.purchase(&setup, 1, seller, 5_000, budget).await;
    // The offer is of 1,000 shares: this one is refused for the offer, by the mempool.
    assert_eq!(
        setup.check_tx_codes(&over, CheckTxLevel::FirstTimeCheck, version()),
        vec![FEE_SHARE_OFFER_INSUFFICIENT]
    );
    setup
        .offers_for_sale(seller, Some((5_000, 1_000_000)), NOW)
        .await;
    assert_eq!(
        setup.check_tx_codes(&over, CheckTxLevel::FirstTimeCheck, version()),
        vec![IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED]
    );
    let transaction = setup.platform.drive.grove.start_transaction();
    let seller_balance = setup.credits(seller, Some(&transaction));
    let result = setup.process(&over, NOW, &transaction);
    assert_unpaid_with_code(&result, IDENTITY_PUBLIC_KEY_BUDGET_EXCEEDED);
    assert_eq!(buyer.remaining_budget(&setup, Some(&transaction)), budget);
    assert_eq!(setup.credits(seller, Some(&transaction)), seller_balance);
    assert_eq!(
        setup.offer(seller, Some(&transaction)),
        offered(5_000, 1_000_000)
    );
    drop(transaction);

    // Four shares leave room for the fee.
    let price = 4_000_000_000;
    let within = buyer.purchase(&setup, 1, seller, 4_000, price).await;
    assert_eq!(
        setup.check_tx_codes(&within, CheckTxLevel::FirstTimeCheck, version()),
        Vec::<u32>::new()
    );
    let transaction = setup.platform.drive.grove.start_transaction();
    let balance_before = buyer.balance(&setup, Some(&transaction));
    let gas = setup.accepted(&within, NOW, &transaction);
    assert_eq!(
        buyer.balance(&setup, Some(&transaction)),
        balance_before - price - gas
    );
    assert_eq!(
        buyer.remaining_budget(&setup, Some(&transaction)),
        budget - price - gas
    );
    assert_eq!(
        setup.credits(seller, Some(&transaction)),
        seller_balance + price
    );
}

/// The largest sale there is: every share a contract can have, a million, bought in one
/// purchase. The seller is left without a holding and without an offer, and the buyer holds
/// the contract's whole owner pot from then on.
#[tokio::test]
async fn should_sell_every_share_a_contract_can_have_in_one_purchase() {
    let setup = Setup::new([1_000_000, 0, 0]).await;
    setup.fill(3_000_000, None);
    let seller = &setup.owner;
    let buyer = &setup.partner_a;
    setup
        .offers_for_sale(seller, Some((1_000_000, 1_000)), NOW)
        .await;
    setup
        .buys(buyer, seller, 1_000_000, 1_000_000_000, 1_000_000_000, NOW)
        .await;
    assert_eq!(setup.holding(seller, None), held(0, 3, 3_000_000));
    assert_eq!(setup.offer(seller, None), None);
    assert_eq!(setup.holding(buyer, None), held(1_000_000, 3, 0));
    setup.fill(1_000_000, None);
    assert_eq!(setup.owed(buyer, 1_000_000, None), 1_000_000);
    assert_eq!(setup.owed(seller, 1_000_000, None), 3_000_000);
    setup.assert_the_books_balance(1_000_000, 4_000_000, None);
}
