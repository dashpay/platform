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
//! Two of these numbers grow for a contract's whole life and never fall: what was paid out,
//! and with it the index. The same credits can be paid into the pot, claimed and spent on
//! fees again, so neither is bounded by the credits that exist, and both are 128 bits wide: a
//! contract whose owner pot turned over the whole credit supply every block could not fill
//! them in the lifetime of a chain. What is in the pot, what a holding has unclaimed and what a
//! holding is owed are credits, 64 bits: none of them ever exceeds the pot.
//!
//! Every operation is checked all the same, and nothing here panics, whatever the values
//! are. An error means the state holds what nothing writes: no transition can make a sum that
//! does not fit, a contract without shares or a holding settled above the index. A caller on
//! a block's path treats it as corrupted state, an internal error, never as a refusal of the
//! transition.

use crate::balances::credits::Credits;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The credits one share of a contract's fee shares has earned so far. It grows for the
/// contract's whole life, so it is wider than credits.
pub type FeeSharesIndex = u128;

/// The credits the holders of a contract's fee shares were ever paid out of its owner fee
/// pot. It grows for the contract's whole life, so it is wider than credits.
pub type FeeSharesPaidOut = u128;

/// Why the accounting of a contract's fee shares cannot be computed. Every one of these is
/// state that nothing writes: see the module's documentation.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeSharesAccountingError {
    /// The contract has no shares, so nothing can be divided between them. A declaration
    /// always has at least one share.
    #[error("a contract's fee shares cannot be divided between 0 shares")]
    NoShares,
    /// What the pot ever took in, what is in it and what was paid out, does not fit in 128
    /// bits.
    #[error("the credits a contract's owner fee pot ever took in do not fit in 128 bits")]
    ReceivedOverflow,
    /// The holding was settled at an index above the current one. What the pot ever took in
    /// never falls, so neither does the index.
    #[error("a fee share holding is settled at index {settled_index}, above the index {index}")]
    SettledAboveIndex {
        /// The index the holding was settled at.
        settled_index: FeeSharesIndex,
        /// The current index.
        index: FeeSharesIndex,
    },
    /// What the holding is owed does not fit in credits. The holdings are never owed more
    /// together than the pot holds, and a pot holds credits.
    #[error("the credits a fee share holding is owed do not fit in 64 bits")]
    OwedOverflow,
    /// What the shareholders were paid out, with this payout, does not fit in 128 bits.
    #[error("the credits paid out to a contract's shareholders do not fit in 128 bits")]
    PaidOutOverflow,
    /// There is a holding, but no record of what the shareholders were paid out. The record is
    /// written with the first holdings, at 0, and never removed.
    #[error("there is a fee share holding but no record of what the shareholders were paid out")]
    PaidOutMissing,
}

/// Everything a contract's owner fee pot ever took in for its shares: what is in the pot and
/// what the shareholders were paid out of it.
pub fn fee_shares_received(
    pot_credits: Credits,
    paid_out: FeeSharesPaidOut,
) -> Result<u128, FeeSharesAccountingError> {
    paid_out
        .checked_add(u128::from(pot_credits))
        .ok_or(FeeSharesAccountingError::ReceivedOverflow)
}

/// The credits one share has earned so far: what the pot ever took in divided by the
/// contract's number of shares, rounded down.
///
/// The index never falls: a fee adds to the pot, and a claim moves credits from the pot to
/// what was paid out.
pub fn fee_shares_index(
    pot_credits: Credits,
    paid_out: FeeSharesPaidOut,
    total_shares: u32,
) -> Result<FeeSharesIndex, FeeSharesAccountingError> {
    fee_shares_received(pot_credits, paid_out)?
        .checked_div(u128::from(total_shares))
        .ok_or(FeeSharesAccountingError::NoShares)
}

/// What the shareholders were paid out once `payout` more credits are: `paid_out + payout`,
/// checked.
pub fn fee_shares_paid_out_after(
    paid_out: FeeSharesPaidOut,
    payout: Credits,
) -> Result<FeeSharesPaidOut, FeeSharesAccountingError> {
    paid_out
        .checked_add(u128::from(payout))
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
    /// that was never settled. 128 bits, like the index it is a past value of. In JSON it is a
    /// number up to the largest integer JavaScript holds exactly, and a string above it.
    #[cfg_attr(
        feature = "json-conversion",
        serde(with = "crate::serialization::json_safe_u128")
    )]
    pub settled_index: FeeSharesIndex,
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
    pub fn owed_at(&self, index: FeeSharesIndex) -> Result<Credits, FeeSharesAccountingError> {
        let earned_per_share = index.checked_sub(self.settled_index).ok_or(
            FeeSharesAccountingError::SettledAboveIndex {
                settled_index: self.settled_index,
                index,
            },
        )?;
        let owed = u128::from(self.shares)
            .checked_mul(earned_per_share)
            .and_then(|earned| earned.checked_add(u128::from(self.unclaimed)))
            .ok_or(FeeSharesAccountingError::OwedOverflow)?;
        Credits::try_from(owed).map_err(|_| FeeSharesAccountingError::OwedOverflow)
    }

    /// The holding settled at `index`: what its shares earned since its settled index is added
    /// to `unclaimed`, and the settled index becomes `index`. Its shares are unchanged, no
    /// credits move, and it is owed at `index` what it was owed before.
    ///
    /// A holding is settled before its number of shares changes, so that what the shares
    /// earned stays with whoever held them then.
    pub fn settled_at(&self, index: FeeSharesIndex) -> Result<Self, FeeSharesAccountingError> {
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
        index: FeeSharesIndex,
    ) -> Result<(Credits, Option<Self>), FeeSharesAccountingError> {
        let owed = self.owed_at(index)?;
        let remaining = (self.shares != 0).then_some(Self {
            shares: self.shares,
            settled_index: index,
            unclaimed: 0,
        });
        Ok((owed, remaining))
    }

    /// What claims paid this holding between this state of it and `after`, the same holding
    /// one block later (`None` once it was removed), when the two states show it.
    ///
    /// A claim pays a holding what it is owed and leaves it settled with nothing unclaimed, or
    /// removes it when it has no shares left. Nothing else lowers what is unclaimed: a
    /// transfer or a purchase settles a holding, which only adds to it. So a holding that has
    /// the same shares afterwards and nothing unclaimed was paid what it was owed at the index
    /// it is settled at afterwards, and a holding without shares that is gone was paid what it
    /// had unclaimed. It is 0 for a holding no claim paid.
    ///
    /// `None` when the two states do not show it: the shares changed in the block, or
    /// something is unclaimed afterwards, so a transfer or a purchase touched the holding
    /// after any claim.
    ///
    /// The two states are a block apart, and a block may hold several transitions of one
    /// holder. The amount is what the block paid the holding, the sum of its claims in it. It
    /// is off in one case the two states cannot show: shares that left the holding and came
    /// back to the same number within the block, with a fee reaching the pot in between.
    pub fn paid_between(&self, after: Option<&Self>) -> Option<Credits> {
        match after {
            Some(after) if after.shares == self.shares && after.unclaimed == 0 => {
                self.owed_at(after.settled_index).ok()
            }
            None if self.shares == 0 => Some(self.unclaimed),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::balances::credits::MAX_CREDITS;

    /// The largest value 64 bits hold, as an index: the old limit of the lifetime counters.
    const OLD_LIMIT: u128 = u64::MAX as u128;

    fn holding(
        shares: u32,
        settled_index: FeeSharesIndex,
        unclaimed: Credits,
    ) -> ContractFeeShareHolding {
        ContractFeeShareHolding {
            shares,
            settled_index,
            unclaimed,
        }
    }

    #[test]
    fn should_tell_what_a_block_paid_a_holding_from_its_two_states() {
        // A claim at index 12 of a holding settled at 5 with 40 unclaimed.
        let before = holding(600, 5, 40);
        let (paid, after) = before.claimed_at(12).expect("expected the claim");
        assert_eq!(paid, 40 + 600 * 7);
        assert_eq!(before.paid_between(after.as_ref()), Some(paid));

        // A holding without shares is paid what it had unclaimed, and is gone.
        let emptied = holding(0, 9, 77);
        let (paid, after) = emptied.claimed_at(30).expect("expected the claim");
        assert_eq!((paid, after), (77, None));
        assert_eq!(emptied.paid_between(None), Some(77));

        // A holding the block did not touch, or only settled where it was, was paid nothing.
        assert_eq!(
            holding(600, 5, 0).paid_between(Some(&holding(600, 5, 0))),
            Some(0)
        );

        // What the two states do not show: the shares changed, something is unclaimed
        // afterwards, a holding with shares that is gone, or a state nothing writes.
        for after in [
            Some(holding(599, 12, 0)),
            Some(holding(601, 12, 0)),
            Some(holding(600, 12, 1)),
            Some(holding(600, 4, 0)),
            None,
        ] {
            assert_eq!(before.paid_between(after.as_ref()), None, "{after:?}");
        }
        // An amount that does not fit is not made up.
        assert_eq!(
            holding(u32::MAX, 0, 0).paid_between(Some(&holding(u32::MAX, u128::MAX, 0))),
            None
        );
        // The index above 64 bits.
        assert_eq!(
            holding(3, OLD_LIMIT, 1).paid_between(Some(&holding(3, OLD_LIMIT + 2, 0))),
            Some(7)
        );
    }

    #[test]
    fn should_count_what_was_paid_out_as_received() {
        assert_eq!(fee_shares_received(0, 0), Ok(0));
        assert_eq!(fee_shares_received(700, 300), Ok(1_000));
        assert_eq!(fee_shares_received(u64::MAX, OLD_LIMIT), Ok(2 * OLD_LIMIT));
        // More was paid out over the contract's life than 64 bits hold.
        assert_eq!(
            fee_shares_received(7, OLD_LIMIT * 1_000),
            Ok(OLD_LIMIT * 1_000 + 7)
        );
        // Only state nothing writes does not fit.
        assert_eq!(fee_shares_received(0, u128::MAX), Ok(u128::MAX));
        assert_eq!(
            fee_shares_received(1, u128::MAX),
            Err(FeeSharesAccountingError::ReceivedOverflow)
        );
        assert_eq!(
            fee_shares_index(1, u128::MAX, 1_000_000),
            Err(FeeSharesAccountingError::ReceivedOverflow)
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
    }

    /// The index of a contract of one share is everything its pot ever took in. That passed
    /// 64 bits once the pot had turned over about 184 million Dash, and the claim was then
    /// refused for good: the index is 128 bits, and it goes on.
    #[test]
    fn should_give_an_index_above_64_bits() {
        // The largest the old width held, and one more.
        assert_eq!(fee_shares_index(u64::MAX, 0, 1), Ok(OLD_LIMIT));
        assert_eq!(fee_shares_index(u64::MAX, 1, 1), Ok(OLD_LIMIT + 1));
        assert_eq!(fee_shares_index(1, OLD_LIMIT, 1), Ok(OLD_LIMIT + 1));
        assert_eq!(fee_shares_index(u64::MAX, OLD_LIMIT, 2), Ok(OLD_LIMIT));
        // A million shares, after a thousand times what 64 bits hold was paid out.
        assert_eq!(
            fee_shares_index(999_998, OLD_LIMIT * 1_000, 1_000_000),
            Ok((OLD_LIMIT * 1_000 + 999_998) / 1_000_000)
        );
        // The largest index there is.
        assert_eq!(fee_shares_index(0, u128::MAX, 1), Ok(u128::MAX));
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
        assert_eq!(holding(0, 5, 11).owed_at(u128::MAX), Ok(11));
        // Above 64 bits the difference is what counts, not the index.
        assert_eq!(
            holding(600_000, OLD_LIMIT + 5, 11).owed_at(OLD_LIMIT + 7),
            Ok(1_200_011)
        );
        assert_eq!(
            holding(600_000, OLD_LIMIT - 1, 0).owed_at(OLD_LIMIT + 1),
            Ok(1_200_000)
        );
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
        // And above 64 bits.
        assert_eq!(
            holding(1, OLD_LIMIT + 2, 0).owed_at(OLD_LIMIT + 1),
            Err(FeeSharesAccountingError::SettledAboveIndex {
                settled_index: OLD_LIMIT + 2,
                index: OLD_LIMIT + 1,
            })
        );
    }

    /// A holding is never owed more than the pot holds, so an owed amount that does not fit
    /// in credits is state nothing writes. It is an error all the same, at every step that
    /// could exceed its width, and never a panic or a wrapped number.
    #[test]
    fn should_refuse_an_owed_amount_that_does_not_fit() {
        // The sum does not fit in credits.
        assert_eq!(
            holding(2, 0, 0).owed_at(OLD_LIMIT),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(1, 0, 1).owed_at(OLD_LIMIT),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(1, 0, 0).owed_at(OLD_LIMIT + 1),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        // The product does not fit in 128 bits.
        assert_eq!(
            holding(2, 0, 0).owed_at(u128::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(u32::MAX, 0, u64::MAX).owed_at(u128::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        // The product fits in 128 bits to the last one, and adding what is unclaimed does not.
        assert_eq!(
            holding(1, 0, 1).owed_at(u128::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(u32::MAX, 0, u64::MAX).settled_at(u128::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        assert_eq!(
            holding(u32::MAX, 0, u64::MAX).claimed_at(u128::MAX),
            Err(FeeSharesAccountingError::OwedOverflow)
        );
        // The largest that fits.
        assert_eq!(holding(1, 0, 0).owed_at(OLD_LIMIT), Ok(u64::MAX));
        assert_eq!(holding(0, 0, u64::MAX).owed_at(u128::MAX), Ok(u64::MAX));
        assert_eq!(
            holding(1, u128::MAX - OLD_LIMIT, 0).owed_at(u128::MAX),
            Ok(u64::MAX)
        );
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

    /// What was paid out passed 64 bits once the pot had turned over about 184 million Dash,
    /// which the same credits do by coming back as fees: it is 128 bits, and it goes on.
    #[test]
    fn should_add_to_a_paid_out_total_above_64_bits() {
        assert_eq!(fee_shares_paid_out_after(10, 5), Ok(15));
        assert_eq!(fee_shares_paid_out_after(OLD_LIMIT - 5, 5), Ok(OLD_LIMIT));
        // One credit more than the old width held.
        assert_eq!(
            fee_shares_paid_out_after(OLD_LIMIT - 5, 6),
            Ok(OLD_LIMIT + 1)
        );
        assert_eq!(
            fee_shares_paid_out_after(OLD_LIMIT, u64::MAX),
            Ok(2 * OLD_LIMIT)
        );
        // Only state nothing writes does not fit.
        assert_eq!(fee_shares_paid_out_after(u128::MAX - 5, 5), Ok(u128::MAX));
        assert_eq!(
            fee_shares_paid_out_after(u128::MAX - 5, 6),
            Err(FeeSharesAccountingError::PaidOutOverflow)
        );
    }

    /// The owner pot of a contract of one share turns over the most credits there can be,
    /// again and again: every claim pays the whole pot, although the index passes 64 bits at
    /// the third and what was paid out with it. This is the case that used to end in a refusal
    /// for good.
    #[test]
    fn should_still_pay_a_claim_after_a_lifetime_turnover_above_64_bits() {
        let mut pot: Credits = 0;
        let mut paid_out: FeeSharesPaidOut = 0;
        let mut held = holding(1, 0, 0);
        for cycle in 1..=5u128 {
            // The same credits come back into the pot as fees.
            pot += MAX_CREDITS;
            let index = fee_shares_index(pot, paid_out, 1).expect("the index fits");
            assert_eq!(index, cycle * u128::from(MAX_CREDITS));
            let (owed, remaining) = held.claimed_at(index).expect("the holding claims");
            assert_eq!(owed, MAX_CREDITS, "cycle {cycle}");
            held = remaining.expect("a holding with shares is kept");
            pot -= owed;
            paid_out = fee_shares_paid_out_after(paid_out, owed).expect("paid out fits");
        }
        assert!(paid_out > OLD_LIMIT);
        assert_eq!(paid_out, 5 * u128::from(MAX_CREDITS));
        assert_eq!(held, holding(1, paid_out, 0));

        // The same with a million shares between two holders, from a state far above 64
        // bits: each is paid its part of what came in since, to the credit.
        const TOTAL: u32 = 1_000_000;
        let paid_out = OLD_LIMIT * 1_000_000;
        let settled = fee_shares_index(0, paid_out, TOTAL).expect("the index fits");
        assert_eq!(settled, OLD_LIMIT);
        let pot = 12_345_000;
        let index = fee_shares_index(pot, paid_out, TOTAL).expect("the index fits");
        assert_eq!(index, OLD_LIMIT + 12);
        assert_eq!(
            holding(600_000, settled, 0).claimed_at(index),
            Ok((7_200_000, Some(holding(600_000, index, 0))))
        );
        assert_eq!(
            holding(400_000, settled, 0).claimed_at(index),
            Ok((4_800_000, Some(holding(400_000, index, 0))))
        );
    }

    /// The books of a contract of three shares, one per holder, for the test below.
    struct Books {
        pot: Credits,
        paid_out: FeeSharesPaidOut,
        holdings: [ContractFeeShareHolding; 3],
        paid: [Credits; 3],
    }

    impl Books {
        const TOTAL: u32 = 3;

        fn index(&self) -> FeeSharesIndex {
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
        assert_eq!(index, u128::from((MAX_CREDITS - 1) / 1_000_000));

        // One holder of every share is owed the pot less the remainder.
        let all = holding(TOTAL, 0, 0).owed_at(index).expect("owed");
        assert_eq!(u128::from(all), index * 1_000_000);
        assert!(all <= pot);
        assert!(pot - all < u64::from(TOTAL));

        // One share is owed the index, and 999,999 shares the rest.
        let one = holding(1, 0, 0).owed_at(index).expect("owed");
        let rest = holding(TOTAL - 1, 0, 0).owed_at(index).expect("owed");
        assert_eq!(u128::from(one), index);
        assert_eq!(one + rest, all);

        // A contract of one share: the holder is owed everything, to the credit.
        let index = fee_shares_index(pot, 0, 1).expect("index");
        assert_eq!(holding(1, 0, 0).owed_at(index), Ok(pot));

        // After everything was paid out once and came back in, the totals still fit.
        let settled = u128::from((MAX_CREDITS - 1) / 1_000_000);
        let index = fee_shares_index(pot, u128::from(pot), TOTAL).expect("index");
        assert_eq!(
            holding(TOTAL, settled, 0).owed_at(index).map(u128::from),
            Ok((index - settled) * 1_000_000)
        );
    }
}
