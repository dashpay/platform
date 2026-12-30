//! The sale of fee shares at a price their holder sets: what an offer is, what it costs to buy
//! from it, and what a purchase or a transfer leaves of it.
//!
//! A holder offers some of its shares for sale at a price in credits per share. The offered
//! shares stay in its holding and keep earning. A buyer takes any part of the offer and pays
//! the seller's price for it. Both holdings are settled at the index first, as for a transfer,
//! so what the shares earned before the sale stays with the seller.
//!
//! One rule holds an offer to its seller: **an offer never covers more shares than its seller
//! has free**, which is what it holds less what the release rule of its original allocation
//! still locks. An offer above that is refused when it is set, and whatever takes shares out of
//! the seller's holding afterwards, a transfer or a purchase, lowers the offer to the free
//! shares that are left, removing it at 0. Time only frees shares. Shares the seller receives
//! later, or that are released later, are therefore never for sale in place of ones it gave
//! away: it has to offer them.
//!
//! Every product is taken in 128 bits and nothing here panics, whatever the values are.

use crate::balances::credits::{Credits, MAX_CREDITS};
use crate::data_contract::config::fee_shares::accounting::{
    ContractFeeShareHolding, FeeSharesIndex,
};
use crate::data_contract::config::fee_shares::transfer::{
    FeeShareHoldingAfterTransfer, FeeShareTransferError,
};
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Identifier;
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

/// An offer of fee shares for sale: how many of the seller's shares, and the price of each in
/// credits. It is what a `setPrice` transition carries and what is stored under the seller's
/// id, in 12 bytes.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(rename_all = "camelCase")]
pub struct ContractFeeShareOffer {
    /// How many of the seller's shares are for sale
    pub shares: u32,
    /// The credits a buyer pays for one share
    pub price_per_share: Credits,
}

impl fmt::Display for ContractFeeShareOffer {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{} shares at {} credits each",
            self.shares, self.price_per_share
        )
    }
}

/// Why a purchase of fee shares cannot be computed. Every one of these is a purchase whose
/// rules were not checked first, or state that nothing writes: a caller on a block's path
/// treats it as an internal error, never as a refusal of the transition.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeShareSaleError {
    /// The two holdings could not be settled and the shares moved.
    #[error(transparent)]
    Transfer(#[from] FeeShareTransferError),
    /// The offer covers fewer shares than the purchase takes. Whoever computes a purchase
    /// checks the offer first.
    #[error("an offer of {offered} fee shares cannot sell {shares}")]
    NotEnoughOffered {
        /// The shares the offer covers.
        offered: u32,
        /// The shares the purchase takes.
        shares: u32,
    },
    /// The shares cost more credits than there are. An offer is refused when its whole price
    /// is above that, so this is state nothing writes.
    #[error(
        "{shares} fee shares at {price_per_share} credits each cost more credits than there are"
    )]
    PriceOverflow {
        /// The shares priced.
        shares: u32,
        /// The price of one share.
        price_per_share: Credits,
    },
}

/// What a purchase or a transfer leaves of the offer of the identity that gave shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeShareOfferChange {
    /// The offer as it is stored afterwards: for fewer shares, at the same price.
    Updated(ContractFeeShareOffer),
    /// Nothing is left of the offer: it is removed.
    Removed,
}

impl FeeShareOfferChange {
    /// The offer left, `None` for one that is removed.
    pub fn offer(&self) -> Option<ContractFeeShareOffer> {
        match self {
            FeeShareOfferChange::Updated(offer) => Some(*offer),
            FeeShareOfferChange::Removed => None,
        }
    }
}

/// What a purchase of fee shares leaves: the two holdings, the seller's offer, and the credits
/// that go from the buyer to the seller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeSharePurchaseSettlement {
    /// The seller's holding after the purchase.
    pub seller: FeeShareHoldingAfterTransfer,
    /// The buyer's holding after the purchase.
    pub buyer: ContractFeeShareHolding,
    /// The seller's offer after the purchase.
    pub offer: FeeShareOfferChange,
    /// The credits the buyer pays the seller: the shares at the seller's price.
    pub price: Credits,
}

/// The state the proof of a `setPrice` of fee shares shows, at the block the proof is of: the
/// signer's offer.
///
/// It is the affected state, not evidence that the transition executed: a later `setPrice`,
/// a purchase from the offer or a transfer by the seller changes the offer again, and an
/// offer names no nonce. Whether the transition executed is what the receipt of its
/// transaction says.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractFeeShareOfferState {
    /// The contract whose fee shares the offer is of
    pub contract_id: Identifier,
    /// The identity that signed the transition, whose offer this is
    pub seller_id: Identifier,
    /// The seller's offer, `None` when it has none: one it withdrew, one that was bought up
    /// or lowered to nothing, or one it never made
    pub offer: Option<ContractFeeShareOffer>,
}

/// The state the proof of a purchase of fee shares shows, at the block the proof is of: the
/// holdings and the credit balances of the buyer and of the seller, and the seller's offer.
///
/// It is the affected state, not evidence that the purchase executed, for the reasons
/// [`ContractFeeShareTransferState`](super::ContractFeeShareTransferState) gives. What the
/// block moved is the difference between this state and the state before the block.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContractFeeSharePurchaseState {
    /// The contract whose fee shares the purchase names
    pub contract_id: Identifier,
    /// The identity that signed the purchase
    pub buyer_id: Identifier,
    /// The buyer's holding of the contract's fee shares, `None` when it holds none
    pub buyer_holding: Option<ContractFeeShareHolding>,
    /// The buyer's credit balance
    pub buyer_balance: Credits,
    /// The identity the purchase names as its seller
    pub seller_id: Identifier,
    /// The seller's holding of the contract's fee shares, `None` when it holds none: a seller
    /// the purchase left with no shares and nothing unclaimed is removed
    pub seller_holding: Option<ContractFeeShareHolding>,
    /// The seller's offer, `None` when it has none: the purchase that takes the last offered
    /// share removes it
    pub seller_offer: Option<ContractFeeShareOffer>,
    /// The seller's credit balance, `None` when the seller named is no identity
    pub seller_balance: Option<Credits>,
}

impl ContractFeeShareOffer {
    /// What `shares` shares cost at this offer's price: `None` when that is more credits than
    /// there are (`MAX_CREDITS`). The product is taken in 128 bits.
    pub fn price_of(&self, shares: u32) -> Option<Credits> {
        u128::from(shares)
            .checked_mul(u128::from(self.price_per_share))
            .and_then(|price| Credits::try_from(price).ok())
            .filter(|price| *price <= MAX_CREDITS)
    }

    /// What the whole offer costs, `None` when that is more credits than there are.
    pub fn total_price(&self) -> Option<Credits> {
        self.price_of(self.shares)
    }

    /// What is left of this offer once its seller has only `free_shares` it may move: nothing
    /// to change (`None`) while the offer fits, the offer lowered to `free_shares`, or its
    /// removal when no share is free.
    ///
    /// This is what keeps an offer from ever covering more shares than its seller has free: a
    /// transfer calls it with the free shares the transfer leaves its sender.
    pub fn limited_to(&self, free_shares: u32) -> Option<FeeShareOfferChange> {
        if self.shares <= free_shares {
            None
        } else if free_shares == 0 {
            Some(FeeShareOfferChange::Removed)
        } else {
            Some(FeeShareOfferChange::Updated(ContractFeeShareOffer {
                shares: free_shares,
                ..*self
            }))
        }
    }

    /// The purchase of `shares` shares from this offer, at `index`.
    ///
    /// `seller` is the seller's holding, of which the release rule of its original allocation
    /// still locks `seller_locked` shares, and `buyer` the buyer's holding, `None` for an
    /// identity without one. Both holdings are settled at `index` and the shares move
    /// ([`ContractFeeShareHolding::transferred_at`]). The buyer pays the shares at this
    /// offer's price. The offer shrinks by what was bought, never stays above the free shares
    /// the seller is left with, and is removed when nothing is left of it.
    ///
    /// Whoever calls this has checked that the offer covers `shares` and that the seller may
    /// move them: a purchase the offer or the holding does not cover is an error here, as is
    /// a price that does not fit.
    pub fn purchased_at(
        &self,
        shares: u32,
        seller: &ContractFeeShareHolding,
        seller_locked: u32,
        buyer: Option<&ContractFeeShareHolding>,
        index: FeeSharesIndex,
    ) -> Result<FeeSharePurchaseSettlement, FeeShareSaleError> {
        let offered_left =
            self.shares
                .checked_sub(shares)
                .ok_or(FeeShareSaleError::NotEnoughOffered {
                    offered: self.shares,
                    shares,
                })?;
        let price = self
            .price_of(shares)
            .ok_or(FeeShareSaleError::PriceOverflow {
                shares,
                price_per_share: self.price_per_share,
            })?;
        let holdings = seller.transferred_at(shares, buyer, index)?;
        // `transferred_at` has checked that the seller holds the shares.
        let free_left = seller
            .shares
            .saturating_sub(shares)
            .saturating_sub(seller_locked);
        let offer = match offered_left.min(free_left) {
            0 => FeeShareOfferChange::Removed,
            left => FeeShareOfferChange::Updated(ContractFeeShareOffer {
                shares: left,
                ..*self
            }),
        };
        Ok(FeeSharePurchaseSettlement {
            seller: holdings.sender,
            buyer: holdings.recipient,
            offer,
            price,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::fee_shares::accounting::FeeSharesAccountingError;

    fn holding(
        shares: u32,
        settled_index: FeeSharesIndex,
        unclaimed: u64,
    ) -> ContractFeeShareHolding {
        ContractFeeShareHolding {
            shares,
            settled_index,
            unclaimed,
        }
    }

    fn offer(shares: u32, price_per_share: Credits) -> ContractFeeShareOffer {
        ContractFeeShareOffer {
            shares,
            price_per_share,
        }
    }

    #[test]
    fn should_price_shares_in_128_bits_and_refuse_more_credits_than_there_are() {
        assert_eq!(offer(10, 7).price_of(3), Some(21));
        assert_eq!(offer(10, 7).total_price(), Some(70));
        assert_eq!(offer(10, 0).price_of(10), Some(0));
        // The most credits there are, exactly, and one more.
        assert_eq!(offer(1, MAX_CREDITS).price_of(1), Some(MAX_CREDITS));
        assert_eq!(offer(1, MAX_CREDITS + 1).price_of(1), None);
        assert_eq!(
            offer(1_000_000, MAX_CREDITS / 1_000_000).total_price(),
            Some(MAX_CREDITS / 1_000_000 * 1_000_000)
        );
        assert_eq!(
            offer(1_000_000, MAX_CREDITS / 1_000_000 + 1).total_price(),
            None
        );
        // A product that does not fit in 64 bits at all is refused, not wrapped.
        assert_eq!(offer(u32::MAX, u64::MAX).total_price(), None);
        assert_eq!(offer(3, u64::MAX / 3 + 1).total_price(), None);
    }

    #[test]
    fn should_lower_an_offer_to_the_shares_its_seller_is_left_with() {
        let offered = offer(60, 9);
        // It still fits: nothing to write.
        assert_eq!(offered.limited_to(60), None);
        assert_eq!(offered.limited_to(u32::MAX), None);
        // One share fewer than offered.
        assert_eq!(
            offered.limited_to(59),
            Some(FeeShareOfferChange::Updated(offer(59, 9)))
        );
        assert_eq!(
            offered.limited_to(1),
            Some(FeeShareOfferChange::Updated(offer(1, 9)))
        );
        // Nothing left to sell.
        assert_eq!(offered.limited_to(0), Some(FeeShareOfferChange::Removed));
        assert_eq!(FeeShareOfferChange::Removed.offer(), None);
        assert_eq!(
            FeeShareOfferChange::Updated(offer(1, 9)).offer(),
            Some(offer(1, 9))
        );
    }

    #[test]
    fn should_settle_both_holdings_move_the_shares_and_charge_the_sellers_price() {
        let seller = holding(600_000, 2, 40);
        let buyer = holding(100_000, 5, 7);
        let settlement = offer(300_000, 11)
            .purchased_at(250_000, &seller, 0, Some(&buyer), 9)
            .expect("the purchase settles");

        // The seller keeps what 600,000 shares earned from index 2 to 9.
        assert_eq!(
            settlement.seller,
            FeeShareHoldingAfterTransfer::Updated(holding(350_000, 9, 40 + 600_000 * 7))
        );
        assert_eq!(settlement.buyer, holding(350_000, 9, 7 + 100_000 * 4));
        assert_eq!(settlement.price, 250_000 * 11);
        assert_eq!(
            settlement.offer,
            FeeShareOfferChange::Updated(offer(50_000, 11))
        );
    }

    #[test]
    fn should_remove_an_offer_bought_up_and_a_seller_left_with_nothing() {
        let settlement = offer(5, 3)
            .purchased_at(5, &holding(5, 9, 0), 0, None, 9)
            .expect("the purchase settles");
        assert_eq!(settlement.offer, FeeShareOfferChange::Removed);
        assert_eq!(settlement.seller, FeeShareHoldingAfterTransfer::Removed);
        assert_eq!(settlement.buyer, holding(5, 9, 0));
        assert_eq!(settlement.price, 15);
    }

    /// The offer left never exceeds the free shares the seller is left with, whatever the two
    /// were before: an offer above them is state nothing writes, and it is not kept.
    #[test]
    fn should_never_leave_an_offer_above_the_free_shares_the_seller_is_left_with() {
        let settlement = offer(100, 2)
            .purchased_at(30, &holding(100, 0, 0), 0, None, 0)
            .expect("the purchase settles");
        assert_eq!(settlement.offer, FeeShareOfferChange::Updated(offer(70, 2)));
        let settlement = offer(100, 2)
            .purchased_at(30, &holding(60, 0, 0), 0, None, 0)
            .expect("the purchase settles");
        assert_eq!(settlement.offer, FeeShareOfferChange::Updated(offer(30, 2)));
        let settlement = offer(100, 2)
            .purchased_at(60, &holding(60, 0, 0), 0, None, 0)
            .expect("the purchase settles");
        assert_eq!(settlement.offer, FeeShareOfferChange::Removed);
        // 50 of the 100 are locked: of the 20 left free, the offer keeps 20 and not 40.
        let settlement = offer(70, 2)
            .purchased_at(30, &holding(100, 0, 0), 50, None, 0)
            .expect("the purchase settles");
        assert_eq!(settlement.offer, FeeShareOfferChange::Updated(offer(20, 2)));
        // Every share left is locked.
        let settlement = offer(70, 2)
            .purchased_at(30, &holding(100, 0, 0), 70, None, 0)
            .expect("the purchase settles");
        assert_eq!(settlement.offer, FeeShareOfferChange::Removed);
    }

    #[test]
    fn should_report_a_purchase_its_rules_do_not_allow_as_an_error_and_never_panic() {
        let seller = holding(10, 0, 0);
        assert_eq!(
            offer(5, 1).purchased_at(6, &seller, 0, None, 0),
            Err(FeeShareSaleError::NotEnoughOffered {
                offered: 5,
                shares: 6
            })
        );
        assert_eq!(
            offer(5, MAX_CREDITS).purchased_at(2, &seller, 0, None, 0),
            Err(FeeShareSaleError::PriceOverflow {
                shares: 2,
                price_per_share: MAX_CREDITS
            })
        );
        // An offer above the holding: the holding is what gives.
        assert_eq!(
            offer(20, 1).purchased_at(11, &seller, 0, None, 0),
            Err(FeeShareSaleError::Transfer(
                FeeShareTransferError::NotEnoughShares {
                    held: 10,
                    shares: 11
                }
            ))
        );
        // A holding settled above the index.
        assert_eq!(
            offer(5, 1).purchased_at(1, &holding(10, 8, 0), 0, None, 7),
            Err(FeeShareSaleError::Transfer(
                FeeShareTransferError::Accounting(FeeSharesAccountingError::SettledAboveIndex {
                    settled_index: 8,
                    index: 7
                })
            ))
        );
    }

    #[test]
    fn should_display_an_offer() {
        assert_eq!(offer(5, 7).to_string(), "5 shares at 7 credits each");
    }
}
