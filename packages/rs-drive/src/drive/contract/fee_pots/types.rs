use dpp::balances::credits::Credits;
use dpp::block::epoch::EpochIndex;
use dpp::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;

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

/// One identity's holding of a contract's fee shares, as Drive stores it. It stores no dates:
/// what a release rule still locks is read from the contract, whose declaration never changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContractFeeShareHolding {
    /// How many of the contract's shares the identity holds
    pub shares: u32,
    /// The credits one share had earned when the holding was last settled: what the owner pot
    /// had ever taken in then, divided by the contract's number of shares. 0 for a holding
    /// that was never settled.
    pub settled_index: u64,
    /// The credits the holding earned up to its last settle and has not claimed
    pub unclaimed: Credits,
}

impl ContractFeeShareHolding {
    /// The holding an allocation of a fee shares declaration starts as: its shares, nothing
    /// settled and nothing unclaimed.
    pub fn new_allocated(shares: u32) -> Self {
        Self {
            shares,
            settled_index: 0,
            unclaimed: 0,
        }
    }
}

/// The stored size of a fee share holding: the shares (4 bytes), the settled index (8 bytes)
/// and the unclaimed credits (8 bytes). Every holding has this size, so a holding that
/// replaces the one before it never changes the size of the item.
pub const CONTRACT_FEE_SHARE_HOLDING_SIZE: usize = 4 + 8 + 8;

/// The stored form of a fee share holding: the shares, four bytes big endian, the settled
/// index, eight bytes big endian, and the unclaimed credits, eight bytes big endian.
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
    let (settled_index, unclaimed) = rest.split_at(8);
    let malformed = |what: &str| format!("the {what} of a fee share holding has the wrong length");
    Ok(ContractFeeShareHolding {
        shares: u32::from_be_bytes(shares.try_into().map_err(|_| malformed("shares"))?),
        settled_index: u64::from_be_bytes(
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

/// The stored size of what a contract's shareholders were paid out: credits, eight bytes.
pub const CONTRACT_FEE_SHARES_PAID_OUT_SIZE: usize = 8;

/// The stored form of what a contract's shareholders were paid out: the credits, eight bytes
/// big endian.
pub fn encode_fee_shares_paid_out(credits: Credits) -> Vec<u8> {
    credits.to_be_bytes().to_vec()
}

/// Reads the stored credits a contract's shareholders were paid out.
pub fn decode_fee_shares_paid_out(value: &[u8]) -> Result<Credits, String> {
    let bytes: [u8; CONTRACT_FEE_SHARES_PAID_OUT_SIZE] = value.try_into().map_err(|_| {
        format!(
            "expected {} bytes, got {}",
            CONTRACT_FEE_SHARES_PAID_OUT_SIZE,
            value.len()
        )
    })?;
    Ok(Credits::from_be_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            settled_index: 0x0506_0708_090a_0b0c,
            unclaimed: 0x0d0e_0f10_1112_1314,
        };
        let stored = encode_fee_share_holding(&holding);
        assert_eq!(stored, (1..=20).collect::<Vec<u8>>());
        assert_eq!(stored.len(), CONTRACT_FEE_SHARE_HOLDING_SIZE);
        assert_eq!(decode_fee_share_holding(&stored), Ok(holding));

        // The largest values of each part come back as they went in.
        let largest = ContractFeeShareHolding {
            shares: u32::MAX,
            settled_index: u64::MAX,
            unclaimed: Credits::MAX,
        };
        assert_eq!(
            decode_fee_share_holding(&encode_fee_share_holding(&largest)),
            Ok(largest)
        );

        // An allocation starts with its shares, nothing settled and nothing unclaimed.
        let allocated = ContractFeeShareHolding::new_allocated(600_000);
        let mut expected = 600_000u32.to_be_bytes().to_vec();
        expected.extend_from_slice(&[0; 16]);
        assert_eq!(encode_fee_share_holding(&allocated), expected);
    }

    #[test]
    fn should_refuse_a_stored_fee_share_holding_of_another_size() {
        for stored in [vec![], vec![0; 4], vec![0; 19], vec![0; 21]] {
            let err =
                decode_fee_share_holding(&stored).expect_err("expected the value to be refused");
            assert!(err.contains("expected 20 bytes"), "{err}");
        }
    }

    #[test]
    fn should_round_trip_the_credits_paid_out_and_refuse_another_size() {
        let stored = encode_fee_shares_paid_out(0x0102_0304_0506_0708);
        assert_eq!(stored, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            decode_fee_shares_paid_out(&stored),
            Ok(0x0102_0304_0506_0708)
        );
        assert_eq!(
            decode_fee_shares_paid_out(&encode_fee_shares_paid_out(0)),
            Ok(0)
        );
        for stored in [vec![], vec![0; 7], vec![0; 9]] {
            let err =
                decode_fee_shares_paid_out(&stored).expect_err("expected the value to be refused");
            assert!(err.contains("expected 8 bytes"), "{err}");
        }
    }
}
