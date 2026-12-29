//! The accounting of a contract's fee shares: what one share has earned so far, what a holding
//! is owed, and what a holding becomes when it is settled or claimed.
//!
//! No transition can pay every holder, so each holding is settled on its own, against an
//! index:
//!
//! * `received = pot + paid out`: everything the owner fee pot ever took in for the shares,
//!   what is still in it and what the holders already claimed out of it.
//! * `index = received / total`, rounded down: the credits one share has earned so far.
//! * A holding is owed `unclaimed + shares * (index - settled index)`.
//!
//! Settling a holding moves what its shares earned since its settled index into `unclaimed`
//! and raises the settled index to the index. No credits move. A claim pays the owed amount
//! out and leaves the holding settled with nothing unclaimed.
//!
//! What the division leaves over, less than `total` credits, stays in the pot and is paid as
//! soon as more comes in. The owed amounts of all holdings therefore never add up to more
//! than the pot holds.
//!
//! Everything is computed in `u128` and checked back into `u64`. Nothing here panics, whatever
//! the values are: a value that does not fit, a contract without shares and a holding settled
//! above the index are errors.

use crate::balances::credits::Credits;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Why the accounting of a contract's fee shares cannot be computed.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeSharesAccountingError {
    /// The contract has no shares, so nothing can be divided between them. A declaration
    /// always has at least one share.
    #[error("a contract's fee shares cannot be divided between 0 shares")]
    NoShares,
    /// What one share has earned does not fit in 64 bits.
    #[error("the credits one fee share has earned do not fit in 64 bits")]
    IndexOverflow,
    /// The holding was settled at an index above the current one. What the pot ever took in
    /// never falls, so neither does the index: such a holding is corrupted state.
    #[error("a fee share holding is settled at index {settled_index}, above the index {index}")]
    SettledAboveIndex {
        /// The index the holding was settled at.
        settled_index: u64,
        /// The current index.
        index: u64,
    },
    /// What the holding is owed does not fit in credits.
    #[error("the credits a fee share holding is owed do not fit in 64 bits")]
    OwedOverflow,
    /// What the shareholders were paid out, with this payout, does not fit in credits.
    #[error("the credits paid out to a contract's shareholders do not fit in 64 bits")]
    PaidOutOverflow,
}

impl FeeSharesAccountingError {
    /// Whether a value did not fit, as opposed to state that holds what nothing writes (no
    /// shares, a holding settled above the index).
    pub fn is_overflow(&self) -> bool {
        match self {
            FeeSharesAccountingError::IndexOverflow
            | FeeSharesAccountingError::OwedOverflow
            | FeeSharesAccountingError::PaidOutOverflow => true,
            FeeSharesAccountingError::NoShares
            | FeeSharesAccountingError::SettledAboveIndex { .. } => false,
        }
    }
}

/// Everything a contract's owner fee pot ever took in for its shares: what is in the pot and
/// what the shareholders were paid out of it. Two `u64` always fit in a `u128`.
pub fn fee_shares_received(pot_credits: Credits, paid_out: Credits) -> u128 {
    u128::from(pot_credits) + u128::from(paid_out)
}

/// The credits one share has earned so far: what the pot ever took in divided by the
/// contract's number of shares, rounded down.
///
/// The index never falls: a fee adds to the pot, and a claim moves credits from the pot to
/// what was paid out.
pub fn fee_shares_index(
    pot_credits: Credits,
    paid_out: Credits,
    total_shares: u32,
) -> Result<u64, FeeSharesAccountingError> {
    let index = fee_shares_received(pot_credits, paid_out)
        .checked_div(u128::from(total_shares))
        .ok_or(FeeSharesAccountingError::NoShares)?;
    u64::try_from(index).map_err(|_| FeeSharesAccountingError::IndexOverflow)
}

/// What the shareholders were paid out once `payout` more credits are: `paid_out + payout`,
/// checked.
pub fn fee_shares_paid_out_after(
    paid_out: Credits,
    payout: Credits,
) -> Result<Credits, FeeSharesAccountingError> {
    paid_out
        .checked_add(payout)
        .ok_or(FeeSharesAccountingError::PaidOutOverflow)
}

/// One identity's holding of a contract's fee shares. It stores no dates: what a release rule
/// still locks is read from the contract, whose declaration never changes.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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

    /// What the holding is owed at `index`: `unclaimed + shares * (index - settled index)`.
    pub fn owed_at(&self, index: u64) -> Result<Credits, FeeSharesAccountingError> {
        let earned_per_share = index.checked_sub(self.settled_index).ok_or(
            FeeSharesAccountingError::SettledAboveIndex {
                settled_index: self.settled_index,
                index,
            },
        )?;
        // 32 bits times 64 bits fits in 96, and adding 64 bits to that fits in 97.
        let owed =
            u128::from(self.unclaimed) + u128::from(self.shares) * u128::from(earned_per_share);
        Credits::try_from(owed).map_err(|_| FeeSharesAccountingError::OwedOverflow)
    }

    /// The holding settled at `index`: what its shares earned since its settled index is added
    /// to `unclaimed`, and the settled index becomes `index`. Its shares are unchanged, no
    /// credits move, and it is owed at `index` what it was owed before.
    ///
    /// A holding is settled before its number of shares changes, so that what the shares
    /// earned stays with whoever held them then.
    pub fn settled_at(&self, index: u64) -> Result<Self, FeeSharesAccountingError> {
        Ok(Self {
            shares: self.shares,
            settled_index: index,
            unclaimed: self.owed_at(index)?,
        })
    }

    /// The claim of the holding at `index`: the credits it is paid, and the holding it
    /// becomes, settled at `index` with nothing unclaimed. A holding left with no shares has
    /// nothing more to earn and is `None`: it is removed.
    pub fn claimed_at(
        &self,
        index: u64,
    ) -> Result<(Credits, Option<Self>), FeeSharesAccountingError> {
        let owed = self.owed_at(index)?;
        let remaining = (self.shares != 0).then_some(Self {
            shares: self.shares,
            settled_index: index,
            unclaimed: 0,
        });
        Ok((owed, remaining))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::balances::credits::MAX_CREDITS;

    fn holding(shares: u32, settled_index: u64, unclaimed: Credits) -> ContractFeeShareHolding {
        ContractFeeShareHolding {
            shares,
            settled_index,
            unclaimed,
        }
    }

    #[test]
    fn should_count_what_was_paid_out_as_received() {
        assert_eq!(fee_shares_received(0, 0), 0);
        assert_eq!(fee_shares_received(700, 300), 1_000);
        assert_eq!(
            fee_shares_received(u64::MAX, u64::MAX),
            2 * u128::from(u64::MAX)
        );
    }

    #[test]
    fn should_round_the_index_down() {
        assert_eq!(fee_shares_index(0, 0, 1_000_000), Ok(0));
        assert_eq!(fee_shares_index(999_999, 0, 1_000_000), Ok(0));
        assert_eq!(fee_shares_index(1_000_000, 0, 1_000_000), Ok(1));
        assert_eq!(fee_shares_index(1_999_999, 0, 1_000_000), Ok(1));
        assert_eq!(fee_shares_index(1_001, 0, 3), Ok(333));
        // A claim moves credits from the pot to what was paid out: the index stays.
        assert_eq!(fee_shares_index(668, 333, 3), Ok(333));
    }

    #[test]
    fn should_refuse_an_index_over_no_shares_instead_of_dividing_by_zero() {
        assert_eq!(
            fee_shares_index(1_000, 0, 0),
            Err(FeeSharesAccountingError::NoShares)
        );
        assert!(!FeeSharesAccountingError::NoShares.is_overflow());
    }

    #[test]
    fn should_refuse_an_index_that_does_not_fit() {
        // One share, and more ever received than 64 bits hold.
        assert_eq!(
            fee_shares_index(u64::MAX, 1, 1),
            Err(FeeSharesAccountingError::IndexOverflow)
        );
        assert!(FeeSharesAccountingError::IndexOverflow.is_overflow());
        // Two shares halve it back into range.
        assert_eq!(fee_shares_index(u64::MAX, u64::MAX, 2), Ok(u64::MAX));
        // The largest that fits with one share.
        assert_eq!(fee_shares_index(u64::MAX, 0, 1), Ok(u64::MAX));
    }

    #[test]
    fn should_owe_a_holding_its_shares_of_what_was_earned_since_it_was_settled() {
        assert_eq!(holding(600_000, 0, 0).owed_at(0), Ok(0));
        assert_eq!(holding(600_000, 0, 0).owed_at(7), Ok(4_200_000));
        assert_eq!(holding(600_000, 5, 0).owed_at(7), Ok(1_200_000));
        assert_eq!(holding(600_000, 5, 11).owed_at(7), Ok(1_200_011));
        // Settled at the index: only what is unclaimed.
        assert_eq!(holding(600_000, 7, 11).owed_at(7), Ok(11));
        // No shares: only what is unclaimed, whatever the index.
        assert_eq!(holding(0, 5, 11).owed_at(u64::MAX), Ok(11));
    }

    #[test]
    fn should_refuse_a_holding_settled_above_the_index_instead_of_underflowing() {
        let error = FeeSharesAccountingError::SettledAboveIndex {
            settled_index: 8,
            index: 7,
        };
        assert_eq!(holding(1, 8, 0).owed_at(7), Err(error));
        assert_eq!(holding(1, 8, 0).settled_at(7), Err(error));
        assert_eq!(holding(1, 8, 0).claimed_at(7), Err(error));
        // Even a holding without shares: its state is not what anything writes.
        assert_eq!(holding(0, 8, 5).owed_at(7), Err(error));
        assert!(!error.is_overflow());
    }

    #[test]
    fn should_refuse_an_owed_amount_that_does_not_fit() {
        assert_eq!(
            holding(2, 0, 0).owed_at(u64::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(1, 0, 1).owed_at(u64::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(u32::MAX, 0, u64::MAX).owed_at(u64::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(u32::MAX, 0, u64::MAX).settled_at(u64::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(u32::MAX, 0, u64::MAX).claimed_at(u64::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert!(FeeSharesAccountingError::OwedOverflow.is_overflow());
        // The largest that fits.
        assert_eq!(holding(1, 0, 0).owed_at(u64::MAX), Ok(u64::MAX));
        assert_eq!(holding(0, 0, u64::MAX).owed_at(u64::MAX), Ok(u64::MAX));
    }

    #[test]
    fn should_settle_a_holding_without_changing_what_it_is_owed() {
        let before = holding(300_000, 2, 40);
        let settled = before.settled_at(9).expect("the holding settles");
        assert_eq!(settled, holding(300_000, 9, 40 + 300_000 * 7));
        assert_eq!(settled.owed_at(9), before.owed_at(9));
        // Settling again at the same index changes nothing.
        assert_eq!(settled.settled_at(9), Ok(settled));
        // What is earned after the settle is owed on top.
        assert_eq!(
            settled.owed_at(10),
            Ok(before.owed_at(9).expect("owed") + 300_000)
        );
    }

    #[test]
    fn should_pay_a_claim_what_is_owed_and_leave_the_holding_settled() {
        let (owed, remaining) = holding(300_000, 2, 40)
            .claimed_at(9)
            .expect("the holding claims");
        assert_eq!(owed, 40 + 300_000 * 7);
        assert_eq!(remaining, Some(holding(300_000, 9, 0)));
        // Claimed, it is owed nothing until the index moves.
        assert_eq!(remaining.expect("kept").owed_at(9), Ok(0));
        assert_eq!(remaining.expect("kept").owed_at(10), Ok(300_000));
    }

    #[test]
    fn should_remove_a_claimed_holding_that_has_no_shares() {
        assert_eq!(holding(0, 2, 40).claimed_at(9), Ok((40, None)));
        assert_eq!(holding(0, 9, 0).claimed_at(9), Ok((0, None)));
    }

    #[test]
    fn should_refuse_a_paid_out_total_that_does_not_fit() {
        assert_eq!(fee_shares_paid_out_after(10, 5), Ok(15));
        assert_eq!(fee_shares_paid_out_after(u64::MAX - 5, 5), Ok(u64::MAX));
        assert_eq!(
            fee_shares_paid_out_after(u64::MAX - 5, 6),
            Err(FeeSharesAccountingError::PaidOutOverflow)
        );
        assert!(FeeSharesAccountingError::PaidOutOverflow.is_overflow());
    }

    /// The books of a contract of three shares, one per holder, for the test below.
    struct Books {
        pot: Credits,
        paid_out: Credits,
        holdings: [ContractFeeShareHolding; 3],
        paid: [Credits; 3],
    }

    impl Books {
        const TOTAL: u32 = 3;

        fn index(&self) -> u64 {
            fee_shares_index(self.pot, self.paid_out, Self::TOTAL).expect("index")
        }

        /// What all the holdings are owed together
        fn owed(&self) -> Credits {
            let index = self.index();
            self.holdings
                .iter()
                .map(|holding| holding.owed_at(index).expect("owed"))
                .sum()
        }

        /// Pays holder `who` what its holding is owed, and returns it
        fn claim(&mut self, who: usize) -> Credits {
            let (owed, remaining) = self.holdings[who].claimed_at(self.index()).expect("claim");
            self.holdings[who] = remaining.expect("a holding with shares is kept");
            self.pot -= owed;
            self.paid_out = fee_shares_paid_out_after(self.paid_out, owed).expect("paid out");
            self.paid[who] += owed;
            owed
        }
    }

    /// Three holders of one share each claim in turn while fees arrive: each gets exactly its
    /// share, the pot always covers what is owed, and the remainder waits until more comes in.
    #[test]
    fn should_never_owe_more_than_the_pot_holds_whatever_the_order_of_claims() {
        let mut books = Books {
            pot: 0,
            paid_out: 0,
            holdings: [holding(1, 0, 0), holding(1, 0, 0), holding(1, 0, 0)],
            paid: [0; 3],
        };

        // 1,001 credits arrive: 333 each, 2 left over.
        books.pot += 1_001;
        assert_eq!(books.owed(), 999);
        assert_eq!(books.claim(1), 333);
        assert!(books.owed() <= books.pot);
        // Claiming again right away pays nothing.
        assert_eq!(books.claim(1), 0);

        // One more credit completes the remainder: one more credit each.
        books.pot += 1;
        assert_eq!(books.claim(1), 1);
        assert_eq!(books.claim(2), 334);
        assert!(books.owed() <= books.pot);

        // 5 more arrive before the first holder ever claimed.
        books.pot += 5;
        assert_eq!(books.claim(0), 335);
        assert_eq!(books.claim(2), 1);
        assert_eq!(books.claim(1), 1);

        // 1,007 came in: 335 each, and 2 wait in the pot.
        assert_eq!(books.paid, [335, 335, 335]);
        assert_eq!(books.pot, 2);
        assert_eq!(books.paid_out, 1_005);
        assert_eq!(books.owed(), 0);
    }

    /// The largest declaration, a pot near the most credits there can be, and one share.
    #[test]
    fn should_hold_at_the_largest_values() {
        const TOTAL: u32 = 1_000_000;
        let pot = MAX_CREDITS - 1;
        let index = fee_shares_index(pot, 0, TOTAL).expect("index");
        assert_eq!(index, (MAX_CREDITS - 1) / 1_000_000);

        // One holder of every share is owed the pot less the remainder.
        let all = holding(TOTAL, 0, 0).owed_at(index).expect("owed");
        assert_eq!(all, index * 1_000_000);
        assert!(all <= pot);
        assert!(pot - all < u64::from(TOTAL));

        // One share is owed the index, and 999,999 shares the rest.
        let one = holding(1, 0, 0).owed_at(index).expect("owed");
        let rest = holding(TOTAL - 1, 0, 0).owed_at(index).expect("owed");
        assert_eq!(one, index);
        assert_eq!(one + rest, all);

        // A contract of one share: the holder is owed everything, to the credit.
        let index = fee_shares_index(pot, 0, 1).expect("index");
        assert_eq!(holding(1, 0, 0).owed_at(index), Ok(pot));

        // After everything was paid out once and came back in, the totals still fit.
        let index = fee_shares_index(pot, pot, TOTAL).expect("index");
        assert_eq!(
            holding(TOTAL, (MAX_CREDITS - 1) / 1_000_000, 0).owed_at(index),
            Ok((index - (MAX_CREDITS - 1) / 1_000_000) * 1_000_000)
        );
    }
}
