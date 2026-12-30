use dpp::balances::credits::Credits;
use dpp::block::epoch::EpochIndex;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::fee_shares::accounting::fee_shares_index;
pub use dpp::data_contract::config::fee_shares::{
    ContractFeeShareHolding, ContractFeeShareOffer, FeeSharesAccountingError, FeeSharesIndex,
    FeeSharesPaidOut,
};
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use grovedb::Element;
use thiserror::Error;

/// What Drive holds about one of a contract's fee pots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContractFeePotState {
    /// The credits in the pot
    pub credits: Credits,
    /// The last payout of the pot (its epoch, its block time and who claimed it), `None` when
    /// the pot was never paid out
    pub last_claim: Option<ContractFeePotLastClaim>,
}

impl ContractFeePotState {
    /// The epoch the pot was last paid out in, `None` when it never was. A pot is paid out at
    /// most once per epoch.
    pub fn last_claim_epoch(&self) -> Option<EpochIndex> {
        self.last_claim.map(|last_claim| last_claim.epoch_index)
    }
}

/// What Drive holds about both fee pots of a contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContractFeePots {
    /// The pot the contract owner claims
    pub owner: ContractFeePotState,
    /// The pot the contract's moderation team shares
    pub moderators: ContractFeePotState,
}

impl ContractFeePots {
    /// The state of `pot`
    pub fn pot(&self, pot: ContractFeePot) -> &ContractFeePotState {
        match pot {
            ContractFeePot::Owner => &self.owner,
            ContractFeePot::Moderators => &self.moderators,
        }
    }

    /// The state of `pot`, mutably
    pub fn pot_mut(&mut self, pot: ContractFeePot) -> &mut ContractFeePotState {
        match pot {
            ContractFeePot::Owner => &mut self.owner,
            ContractFeePot::Moderators => &mut self.moderators,
        }
    }
}

/// Everything Drive holds that says what one identity is owed for its fee shares of a contract:
/// its holding, the credits in the contract's owner fee pot and what the shareholders were paid
/// out of that pot. Only the contract's number of shares is missing, which the contract itself
/// holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareHoldingState {
    /// The contract the state was read for
    pub contract_id: Identifier,
    /// The identity's holding, `None` when it holds no fee shares of the contract
    pub holding: Option<ContractFeeShareHolding>,
    /// The credits in the contract's owner fee pot, on a contract without fee shares too
    pub pot_credits: Credits,
    /// What the shareholders were ever paid out of the pot, `None` when the contract declares no
    /// fee shares: a contract that declares them holds it from then on, 0 at first
    pub paid_out: Option<FeeSharesPaidOut>,
}

/// Why what an identity is owed for its fee shares cannot be told from a
/// [`ContractFeeShareHoldingState`] and a contract.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractFeeShareOwedError {
    /// The contract is not the one the state was read for.
    #[error("the fee share holding is of contract {holding_of}, not of contract {given}")]
    AnotherContract {
        /// The contract the state was read for
        holding_of: Identifier,
        /// The contract given
        given: Identifier,
    },
    /// There is a holding, and the contract declares no fee shares: it is a version from before
    /// the declaration, which does not say how many shares there are.
    #[error("the version given of contract {0} is from before it declared its fee shares")]
    NotDeclared(Identifier),
    /// The state holds what nothing writes.
    #[error(transparent)]
    Accounting(#[from] FeeSharesAccountingError),
}

impl ContractFeeShareHoldingState {
    /// Whether the contract declares fee shares, which what was paid out tells whether the
    /// identity holds any or not.
    pub fn declares_fee_shares(&self) -> bool {
        self.paid_out.is_some()
    }

    /// The credits the identity is owed: what a claim of the owner pot would pay it. An identity
    /// without a holding is owed nothing.
    ///
    /// The arithmetic is dpp's, the one the claim is validated with.
    ///
    /// # Parameters
    ///
    /// * `contract`: The contract the state was read for, which holds the number of its shares.
    ///   The number never changes, so any version of the contract that declares them serves.
    ///
    /// # Returns
    ///
    /// * `Ok(Credits)` with the credits owed.
    /// * `Err(ContractFeeShareOwedError)` when `contract` is another contract, whether there is a
    ///   holding or not, when there is a holding and `contract` declares no fee shares, or when
    ///   the state holds what nothing writes, such as a holding without what was paid out.
    pub fn owed(&self, contract: &DataContract) -> Result<Credits, ContractFeeShareOwedError> {
        if contract.id() != self.contract_id {
            return Err(ContractFeeShareOwedError::AnotherContract {
                holding_of: self.contract_id,
                given: contract.id(),
            });
        }
        let Some(holding) = self.holding else {
            return Ok(0);
        };
        let total_shares = contract
            .config()
            .fee_shares()
            .ok_or(ContractFeeShareOwedError::NotDeclared(self.contract_id))?
            .total();
        let paid_out = self
            .paid_out
            .ok_or(FeeSharesAccountingError::PaidOutMissing)?;
        let index = fee_shares_index(self.pot_credits, paid_out, total_shares)?;
        Ok(holding.owed_at(index)?)
    }
}

/// One page of the holders of a contract's fee shares: at most `limit` identities in id order,
/// continuing after `start_after`. A page shorter than the limit is the last one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareHoldersQuery {
    /// Continue after this identity id.
    pub start_after: Option<Identifier>,
    /// At most this many holders.
    pub limit: u16,
}

/// One holder of a contract's fee shares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareHolder {
    /// The identity that holds the shares.
    pub identity_id: Identifier,
    /// What it holds.
    pub holding: ContractFeeShareHolding,
}

impl ContractFeeShareHolder {
    /// Reads a holder from its key and element under the contract's holdings.
    pub(crate) fn from_key_element(key: &[u8], element: &Element) -> Result<Self, String> {
        let identity_id = Identifier::from_bytes(key).map_err(|_| {
            format!(
                "a holding is keyed by {} bytes, not an identity id",
                key.len()
            )
        })?;
        let Element::Item(value, _) = element else {
            return Err(format!(
                "the holding of identity {identity_id} is not an item"
            ));
        };
        Ok(Self {
            identity_id,
            holding: decode_fee_share_holding(value)?,
        })
    }
}

/// One page of the open offers of a contract's fee shares for sale: at most `limit` sellers in
/// id order, continuing after `start_after`. A page shorter than the limit is the last one.
///
/// The offers are stored under their sellers' ids and nowhere else, so that is the one order a
/// page can come in: there is no order by price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareOffersQuery {
    /// Continue after this seller id.
    pub start_after: Option<Identifier>,
    /// At most this many offers.
    pub limit: u16,
}

impl ContractFeeShareOffersQuery {
    /// The query that reads the offer of `seller_id` alone: the first offer at or after it,
    /// which is the seller's when the seller has one. Its proof shows that offer, or that the
    /// seller has none: a page that starts with a later seller, or is empty, shows there is
    /// nothing at the seller's id.
    pub fn of_seller(seller_id: Identifier) -> Self {
        Self {
            start_after: identifier_before(seller_id),
            limit: 1,
        }
    }
}

/// The identifier right before `id` in the order the trees keep their keys in, `None` for the
/// first identifier there is.
fn identifier_before(id: Identifier) -> Option<Identifier> {
    let mut bytes = id.to_buffer();
    for byte in bytes.iter_mut().rev() {
        if *byte == 0 {
            *byte = u8::MAX;
        } else {
            *byte -= 1;
            return Some(Identifier::from(bytes));
        }
    }
    None
}

/// One open offer of a contract's fee shares for sale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractFeeShareSellerOffer {
    /// The identity that offers the shares.
    pub seller_id: Identifier,
    /// How many of its shares it offers, and the price of each.
    pub offer: ContractFeeShareOffer,
}

impl ContractFeeShareSellerOffer {
    /// Reads an offer from its key and element under the contract's offers.
    pub(crate) fn from_key_element(key: &[u8], element: &Element) -> Result<Self, String> {
        let seller_id = Identifier::from_bytes(key).map_err(|_| {
            format!(
                "an offer is keyed by {} bytes, not an identity id",
                key.len()
            )
        })?;
        let Element::Item(value, _) = element else {
            return Err(format!("the offer of identity {seller_id} is not an item"));
        };
        Ok(Self {
            seller_id,
            offer: decode_fee_share_offer(value)?,
        })
    }
}

/// The stored size of a last claim: the epoch index (2 bytes), the block time (8 bytes) and the
/// claimant's id (32 bytes). Every last claim has this size, so a claim that replaces the one
/// before it never changes the size of the item.
pub const CONTRACT_FEE_POT_LAST_CLAIM_SIZE: usize = 2 + 8 + 32;

/// The stored form of a last claim: the epoch index, two bytes big endian, the block time in
/// milliseconds, eight bytes big endian, and the 32 bytes of the claimant's id.
pub fn encode_last_claim(last_claim: &ContractFeePotLastClaim) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(CONTRACT_FEE_POT_LAST_CLAIM_SIZE);
    bytes.extend_from_slice(&last_claim.epoch_index.to_be_bytes());
    bytes.extend_from_slice(&last_claim.time_ms.to_be_bytes());
    bytes.extend_from_slice(last_claim.claimant_id.as_slice());
    bytes
}

/// Reads a stored last claim.
pub fn decode_last_claim(value: &[u8]) -> Result<ContractFeePotLastClaim, String> {
    let bytes: &[u8; CONTRACT_FEE_POT_LAST_CLAIM_SIZE] = value.try_into().map_err(|_| {
        format!(
            "expected {} bytes, got {}",
            CONTRACT_FEE_POT_LAST_CLAIM_SIZE,
            value.len()
        )
    })?;
    let (epoch_index, rest) = bytes.split_at(2);
    let (time_ms, claimant_id) = rest.split_at(8);
    let malformed = |what: &str| format!("the {what} of a last claim has the wrong length");
    Ok(ContractFeePotLastClaim {
        epoch_index: EpochIndex::from_be_bytes(
            epoch_index
                .try_into()
                .map_err(|_| malformed("epoch index"))?,
        ),
        time_ms: TimestampMillis::from_be_bytes(
            time_ms.try_into().map_err(|_| malformed("block time"))?,
        ),
        claimant_id: Identifier::from_bytes(claimant_id).map_err(|_| malformed("claimant id"))?,
    })
}

/// The stored size of a fee share holding: the shares (4 bytes), the settled index (16 bytes)
/// and the unclaimed credits (8 bytes). Every holding has this size, so a holding that
/// replaces the one before it never changes the size of the item.
pub const CONTRACT_FEE_SHARE_HOLDING_SIZE: usize = 4 + 16 + 8;

/// The stored form of a fee share holding: the shares, four bytes big endian, the settled
/// index, sixteen bytes big endian, and the unclaimed credits, eight bytes big endian. The
/// settled index is a past value of the index, which grows for the contract's whole life, so
/// it is 128 bits; what is unclaimed never exceeds the pot, so it is credits.
pub fn encode_fee_share_holding(holding: &ContractFeeShareHolding) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(CONTRACT_FEE_SHARE_HOLDING_SIZE);
    bytes.extend_from_slice(&holding.shares.to_be_bytes());
    bytes.extend_from_slice(&holding.settled_index.to_be_bytes());
    bytes.extend_from_slice(&holding.unclaimed.to_be_bytes());
    bytes
}

/// Reads a stored fee share holding.
pub fn decode_fee_share_holding(value: &[u8]) -> Result<ContractFeeShareHolding, String> {
    let bytes: &[u8; CONTRACT_FEE_SHARE_HOLDING_SIZE] = value.try_into().map_err(|_| {
        format!(
            "expected {} bytes, got {}",
            CONTRACT_FEE_SHARE_HOLDING_SIZE,
            value.len()
        )
    })?;
    let (shares, rest) = bytes.split_at(4);
    let (settled_index, unclaimed) = rest.split_at(16);
    let malformed = |what: &str| format!("the {what} of a fee share holding has the wrong length");
    Ok(ContractFeeShareHolding {
        shares: u32::from_be_bytes(shares.try_into().map_err(|_| malformed("shares"))?),
        settled_index: FeeSharesIndex::from_be_bytes(
            settled_index
                .try_into()
                .map_err(|_| malformed("settled index"))?,
        ),
        unclaimed: Credits::from_be_bytes(
            unclaimed
                .try_into()
                .map_err(|_| malformed("unclaimed credits"))?,
        ),
    })
}

/// The stored size of what a contract's shareholders were paid out: sixteen bytes. It grows
/// for the contract's whole life, as the same credits come back into the pot as fees, so it
/// is wider than credits.
pub const CONTRACT_FEE_SHARES_PAID_OUT_SIZE: usize = 16;

/// The stored form of what a contract's shareholders were paid out: sixteen bytes big endian.
pub fn encode_fee_shares_paid_out(paid_out: FeeSharesPaidOut) -> Vec<u8> {
    paid_out.to_be_bytes().to_vec()
}

/// Reads what a contract's shareholders were paid out, as stored.
pub fn decode_fee_shares_paid_out(value: &[u8]) -> Result<FeeSharesPaidOut, String> {
    let bytes: [u8; CONTRACT_FEE_SHARES_PAID_OUT_SIZE] = value.try_into().map_err(|_| {
        format!(
            "expected {} bytes, got {}",
            CONTRACT_FEE_SHARES_PAID_OUT_SIZE,
            value.len()
        )
    })?;
    Ok(FeeSharesPaidOut::from_be_bytes(bytes))
}

/// The stored size of an offer of fee shares for sale: the shares (4 bytes) and the price of
/// one share (8 bytes). Every offer has this size, so an offer that replaces the one before it
/// never changes the size of the item.
pub const CONTRACT_FEE_SHARE_OFFER_SIZE: usize = 4 + 8;

/// The stored form of an offer of fee shares for sale: the shares, four bytes big endian, and
/// the price of one share in credits, eight bytes big endian.
pub fn encode_fee_share_offer(offer: &ContractFeeShareOffer) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(CONTRACT_FEE_SHARE_OFFER_SIZE);
    bytes.extend_from_slice(&offer.shares.to_be_bytes());
    bytes.extend_from_slice(&offer.price_per_share.to_be_bytes());
    bytes
}

/// Reads a stored offer of fee shares for sale.
pub fn decode_fee_share_offer(value: &[u8]) -> Result<ContractFeeShareOffer, String> {
    let bytes: &[u8; CONTRACT_FEE_SHARE_OFFER_SIZE] = value.try_into().map_err(|_| {
        format!(
            "expected {} bytes, got {}",
            CONTRACT_FEE_SHARE_OFFER_SIZE,
            value.len()
        )
    })?;
    let (shares, price_per_share) = bytes.split_at(4);
    let malformed = |what: &str| format!("the {what} of a fee share offer has the wrong length");
    Ok(ContractFeeShareOffer {
        shares: u32::from_be_bytes(shares.try_into().map_err(|_| malformed("shares"))?),
        price_per_share: Credits::from_be_bytes(
            price_per_share
                .try_into()
                .map_err(|_| malformed("price of one share"))?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_name_the_identifier_right_before_a_seller() {
        let id = |bytes: [u8; 32]| Identifier::from(bytes);
        assert_eq!(identifier_before(id([0; 32])), None);
        let mut one = [0; 32];
        one[31] = 1;
        assert_eq!(identifier_before(id(one)), Some(id([0; 32])));
        // A borrow runs through every trailing zero byte.
        let mut borrowed = [7; 32];
        borrowed[30] = 0;
        borrowed[31] = 0;
        let mut expected = [7; 32];
        expected[29] = 6;
        expected[30] = 0xff;
        expected[31] = 0xff;
        assert_eq!(identifier_before(id(borrowed)), Some(id(expected)));
        let mut last_but_one = [0xff; 32];
        last_but_one[31] = 0xfe;
        assert_eq!(identifier_before(id([0xff; 32])), Some(id(last_but_one)));

        assert_eq!(
            ContractFeeShareOffersQuery::of_seller(id(one)),
            ContractFeeShareOffersQuery {
                start_after: Some(id([0; 32])),
                limit: 1,
            }
        );
        assert_eq!(
            ContractFeeShareOffersQuery::of_seller(id([0; 32])),
            ContractFeeShareOffersQuery {
                start_after: None,
                limit: 1,
            }
        );
    }

    #[test]
    fn should_round_trip_a_fee_share_offer_through_its_stored_form() {
        let offer = ContractFeeShareOffer {
            shares: 0x0102_0304,
            price_per_share: 0x0506_0708_090a_0b0c,
        };
        let stored = encode_fee_share_offer(&offer);
        assert_eq!(stored, (1..=12).collect::<Vec<u8>>());
        assert_eq!(stored.len(), CONTRACT_FEE_SHARE_OFFER_SIZE);
        assert_eq!(decode_fee_share_offer(&stored), Ok(offer));

        // The largest and the smallest values of each part come back as they went in.
        for offer in [
            ContractFeeShareOffer {
                shares: u32::MAX,
                price_per_share: Credits::MAX,
            },
            ContractFeeShareOffer {
                shares: 1,
                price_per_share: 1,
            },
        ] {
            assert_eq!(
                decode_fee_share_offer(&encode_fee_share_offer(&offer)),
                Ok(offer)
            );
        }
    }

    #[test]
    fn should_refuse_a_stored_fee_share_offer_of_another_size() {
        // 28 bytes is a holding, which must never be read as an offer.
        for stored in [vec![], vec![0; 4], vec![0; 11], vec![0; 13], vec![0; 28]] {
            let err =
                decode_fee_share_offer(&stored).expect_err("expected the value to be refused");
            assert!(err.contains("expected 12 bytes"), "{err}");
        }
    }

    #[test]
    fn should_round_trip_a_last_claim_through_its_stored_form() {
        let last_claim = ContractFeePotLastClaim {
            epoch_index: 0x0102,
            time_ms: 0x0304_0506_0708_090a,
            claimant_id: Identifier::from([0xee; 32]),
        };
        let stored = encode_last_claim(&last_claim);
        let mut expected = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        expected.extend_from_slice(&[0xee; 32]);
        assert_eq!(stored, expected);
        assert_eq!(decode_last_claim(&stored), Ok(last_claim));
    }

    #[test]
    fn should_refuse_a_stored_last_claim_of_another_size() {
        // The two bytes of the epoch alone, which is what a claim stored before it recorded
        // its time and its claimant.
        for stored in [vec![], vec![0, 7], vec![0; 41], vec![0; 43]] {
            let err = decode_last_claim(&stored).expect_err("expected the value to be refused");
            assert!(err.contains("expected 42 bytes"), "{err}");
        }
    }

    #[test]
    fn should_round_trip_a_fee_share_holding_through_its_stored_form() {
        let holding = ContractFeeShareHolding {
            shares: 0x0102_0304,
            settled_index: 0x0506_0708_090a_0b0c_0d0e_0f10_1112_1314,
            unclaimed: 0x1516_1718_191a_1b1c,
        };
        let stored = encode_fee_share_holding(&holding);
        assert_eq!(stored, (1..=28).collect::<Vec<u8>>());
        assert_eq!(stored.len(), CONTRACT_FEE_SHARE_HOLDING_SIZE);
        assert_eq!(decode_fee_share_holding(&stored), Ok(holding));

        // The largest values of each part come back as they went in.
        let largest = ContractFeeShareHolding {
            shares: u32::MAX,
            settled_index: u128::MAX,
            unclaimed: Credits::MAX,
        };
        assert_eq!(
            decode_fee_share_holding(&encode_fee_share_holding(&largest)),
            Ok(largest)
        );

        // A settled index one above what 64 bits hold, the old width of the stored form.
        let above_64_bits = ContractFeeShareHolding {
            shares: 1,
            settled_index: u128::from(u64::MAX) + 1,
            unclaimed: 0,
        };
        let stored = encode_fee_share_holding(&above_64_bits);
        let mut expected = vec![0, 0, 0, 1];
        expected.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
        expected.extend_from_slice(&[0; 8]);
        assert_eq!(stored, expected);
        assert_eq!(decode_fee_share_holding(&stored), Ok(above_64_bits));

        // An allocation starts with its shares, nothing settled and nothing unclaimed.
        let allocated = ContractFeeShareHolding::new_allocated(600_000);
        let mut expected = 600_000u32.to_be_bytes().to_vec();
        expected.extend_from_slice(&[0; 24]);
        assert_eq!(encode_fee_share_holding(&allocated), expected);
    }

    #[test]
    fn should_refuse_a_stored_fee_share_holding_of_another_size() {
        // 20 bytes is what a holding with a 64 bit settled index took.
        for stored in [vec![], vec![0; 4], vec![0; 20], vec![0; 27], vec![0; 29]] {
            let err =
                decode_fee_share_holding(&stored).expect_err("expected the value to be refused");
            assert!(err.contains("expected 28 bytes"), "{err}");
        }
    }

    #[test]
    fn should_round_trip_what_was_paid_out_and_refuse_another_size() {
        let stored = encode_fee_shares_paid_out(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
        assert_eq!(stored, (1..=16).collect::<Vec<u8>>());
        assert_eq!(
            decode_fee_shares_paid_out(&stored),
            Ok(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10)
        );
        assert_eq!(
            decode_fee_shares_paid_out(&encode_fee_shares_paid_out(0)),
            Ok(0)
        );
        // One above what 64 bits hold, and the largest there is.
        for paid_out in [u128::from(u64::MAX) + 1, u128::MAX] {
            assert_eq!(
                decode_fee_shares_paid_out(&encode_fee_shares_paid_out(paid_out)),
                Ok(paid_out)
            );
        }
        // 8 bytes is what the total took at 64 bits.
        for stored in [vec![], vec![0; 8], vec![0; 15], vec![0; 17]] {
            let err =
                decode_fee_shares_paid_out(&stored).expect_err("expected the value to be refused");
            assert!(err.contains("expected 16 bytes"), "{err}");
        }
    }
}
