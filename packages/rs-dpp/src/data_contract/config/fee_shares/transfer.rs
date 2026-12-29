//! What a transfer of fee shares does to the two holdings it touches, and how many of an
//! identity's shares the declaration still locks.
//!
//! Both holdings are settled at the index first, so what the shares earned before the transfer
//! stays with whoever held them then. Then the shares move. No credits move.

use crate::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use crate::data_contract::config::fee_shares::accounting::{
    ContractFeeShareHolding, FeeSharesAccountingError,
};
use crate::data_contract::config::fee_shares::ContractFeeShares;
use crate::identity::TimestampMillis;
use platform_value::Identifier;
use thiserror::Error;

/// Why a transfer of fee shares cannot be computed.
#[derive(Error, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeShareTransferError {
    /// A holding could not be settled at the index.
    #[error(transparent)]
    Accounting(#[from] FeeSharesAccountingError),
    /// The sender holds fewer shares than the transfer moves. Whoever computes a transfer
    /// checks the sender's shares first.
    #[error("a holding of {held} fee shares cannot give {shares}")]
    NotEnoughShares {
        /// The shares the sender holds.
        held: u32,
        /// The shares the transfer moves.
        shares: u32,
    },
    /// The recipient would hold more shares than 32 bits count. The holdings of a contract add
    /// up to its number of shares, so this is state nothing writes.
    #[error("a holding of {held} fee shares cannot take {shares} more")]
    TooManyShares {
        /// The shares the recipient holds.
        held: u32,
        /// The shares the transfer moves.
        shares: u32,
    },
}

impl FeeShareTransferError {
    /// Whether an amount of the accounting did not fit, as opposed to state that holds what
    /// nothing writes or a transfer its sender cannot make.
    pub fn is_overflow(&self) -> bool {
        match self {
            FeeShareTransferError::Accounting(error) => error.is_overflow(),
            FeeShareTransferError::NotEnoughShares { .. }
            | FeeShareTransferError::TooManyShares { .. } => false,
        }
    }
}

/// What a transfer leaves of the holding it took shares from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeShareHoldingAfterTransfer {
    /// The holding as it is stored after the transfer: settled at the index, with fewer
    /// shares. One left with no shares stays while it has credits to claim.
    Updated(ContractFeeShareHolding),
    /// The holding has no shares left and nothing unclaimed: it is removed.
    Removed,
}

impl FeeShareHoldingAfterTransfer {
    /// The holding the transfer leaves, `None` for one that is removed.
    pub fn holding(&self) -> Option<ContractFeeShareHolding> {
        match self {
            FeeShareHoldingAfterTransfer::Updated(holding) => Some(*holding),
            FeeShareHoldingAfterTransfer::Removed => None,
        }
    }
}

/// The two holdings a transfer of fee shares leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeShareTransferSettlement {
    /// The sender's holding after the transfer.
    pub sender: FeeShareHoldingAfterTransfer,
    /// The recipient's holding after the transfer.
    pub recipient: ContractFeeShareHolding,
}

impl ContractFeeShareHolding {
    /// The transfer of `shares` of this holding's shares to `recipient`, the holding the
    /// recipient has (`None` for an identity without one), at `index`.
    ///
    /// Both holdings are settled at `index`, then the shares move: each side keeps what its
    /// shares earned up to `index` as unclaimed credits, and from then on earns for the shares
    /// it holds after the transfer. A recipient without a holding gets one settled at `index`,
    /// so it earns nothing for the time before it held the shares. A sender left with no
    /// shares and nothing unclaimed is removed; one with unclaimed credits stays, to claim.
    ///
    /// What the two holdings are owed together at `index` is the same before and after.
    pub fn transferred_at(
        &self,
        shares: u32,
        recipient: Option<&ContractFeeShareHolding>,
        index: u64,
    ) -> Result<FeeShareTransferSettlement, FeeShareTransferError> {
        let settled_sender = self.settled_at(index)?;
        let sender_shares = settled_sender.shares.checked_sub(shares).ok_or(
            FeeShareTransferError::NotEnoughShares {
                held: settled_sender.shares,
                shares,
            },
        )?;
        let sender = if sender_shares == 0 && settled_sender.unclaimed == 0 {
            FeeShareHoldingAfterTransfer::Removed
        } else {
            FeeShareHoldingAfterTransfer::Updated(ContractFeeShareHolding {
                shares: sender_shares,
                ..settled_sender
            })
        };

        let settled_recipient = match recipient {
            Some(recipient) => recipient.settled_at(index)?,
            None => ContractFeeShareHolding {
                shares: 0,
                settled_index: index,
                unclaimed: 0,
            },
        };
        let recipient_shares = settled_recipient.shares.checked_add(shares).ok_or(
            FeeShareTransferError::TooManyShares {
                held: settled_recipient.shares,
                shares,
            },
        )?;

        Ok(FeeShareTransferSettlement {
            sender,
            recipient: ContractFeeShareHolding {
                shares: recipient_shares,
                ..settled_recipient
            },
        })
    }
}

impl ContractFeeShares {
    /// How many shares the declaration still locks for `identity` at `now`: what the release
    /// rule of its original allocation has not freed yet, and 0 for an identity the
    /// declaration allocates nothing to or whose allocation has no rule.
    ///
    /// The declaration never changes, so this is computed from the contract and never stored.
    /// An identity may move what it holds less this number: shares it got from someone else
    /// are free, and so is whatever of its allocation the rule has released.
    ///
    /// The contract-wide lock (`lockedUntil`) is a separate rule: see
    /// [`ContractFeeSharesV0Getters::is_locked_at`].
    pub fn locked_shares_of(&self, identity: &Identifier, now: TimestampMillis) -> u32 {
        self.allocations()
            .iter()
            .find(|allocation| allocation.identity == *identity)
            .map(|allocation| {
                allocation
                    .shares
                    .saturating_sub(allocation.free_shares(now))
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use crate::data_contract::config::fee_shares::{
        ContractFeeShareAllocation, FeeShareReleaseRule, GradualFeeShareRelease,
    };

    fn holding(shares: u32, settled_index: u64, unclaimed: u64) -> ContractFeeShareHolding {
        ContractFeeShareHolding {
            shares,
            settled_index,
            unclaimed,
        }
    }

    fn owed_together(
        sender: Option<ContractFeeShareHolding>,
        recipient: Option<ContractFeeShareHolding>,
        index: u64,
    ) -> u64 {
        [sender, recipient]
            .into_iter()
            .flatten()
            .map(|holding| holding.owed_at(index).expect("owed"))
            .sum()
    }

    #[test]
    fn should_settle_both_holdings_then_move_the_shares() {
        let sender = holding(600_000, 2, 40);
        let recipient = holding(100_000, 5, 7);
        let settlement = sender
            .transferred_at(250_000, Some(&recipient), 9)
            .expect("the transfer settles");

        // The sender keeps what 600,000 shares earned from index 2 to 9.
        assert_eq!(
            settlement.sender,
            FeeShareHoldingAfterTransfer::Updated(holding(350_000, 9, 40 + 600_000 * 7))
        );
        // The recipient keeps what 100,000 shares earned from index 5 to 9.
        assert_eq!(settlement.recipient, holding(350_000, 9, 7 + 100_000 * 4));
    }

    #[test]
    fn should_leave_what_both_holdings_are_owed_together_unchanged() {
        let sender = holding(600_000, 2, 40);
        let recipient = holding(100_000, 5, 7);
        let before = owed_together(Some(sender), Some(recipient), 9);
        let settlement = sender
            .transferred_at(250_000, Some(&recipient), 9)
            .expect("the transfer settles");
        assert_eq!(
            owed_together(settlement.sender.holding(), Some(settlement.recipient), 9),
            before
        );
        // And what is earned afterwards follows the shares: one more credit per share.
        assert_eq!(
            owed_together(settlement.sender.holding(), Some(settlement.recipient), 10),
            before + 700_000
        );
    }

    #[test]
    fn should_give_a_recipient_without_a_holding_one_settled_at_the_index() {
        let settlement = holding(600_000, 0, 0)
            .transferred_at(1, None, 9)
            .expect("the transfer settles");
        assert_eq!(settlement.recipient, holding(1, 9, 0));
        // It earns nothing for the time before it held the share.
        assert_eq!(settlement.recipient.owed_at(9), Ok(0));
        assert_eq!(settlement.recipient.owed_at(10), Ok(1));
    }

    #[test]
    fn should_remove_a_sender_left_with_no_shares_and_nothing_unclaimed() {
        let settlement = holding(5, 9, 0)
            .transferred_at(5, None, 9)
            .expect("the transfer settles");
        assert_eq!(settlement.sender, FeeShareHoldingAfterTransfer::Removed);
        assert_eq!(settlement.sender.holding(), None);
        assert_eq!(settlement.recipient, holding(5, 9, 0));
    }

    #[test]
    fn should_keep_a_sender_left_with_no_shares_while_it_has_credits_to_claim() {
        // Unclaimed credits it already had.
        let settlement = holding(5, 9, 3)
            .transferred_at(5, None, 9)
            .expect("the transfer settles");
        assert_eq!(
            settlement.sender,
            FeeShareHoldingAfterTransfer::Updated(holding(0, 9, 3))
        );
        // Credits its shares earned up to the transfer.
        let settlement = holding(5, 7, 0)
            .transferred_at(5, None, 9)
            .expect("the transfer settles");
        assert_eq!(
            settlement.sender,
            FeeShareHoldingAfterTransfer::Updated(holding(0, 9, 10))
        );
    }

    #[test]
    fn should_refuse_a_transfer_of_more_shares_than_the_sender_holds() {
        let error = holding(5, 0, 0)
            .transferred_at(6, None, 0)
            .expect_err("the sender has 5");
        assert_eq!(
            error,
            FeeShareTransferError::NotEnoughShares { held: 5, shares: 6 }
        );
        assert!(!error.is_overflow());
    }

    #[test]
    fn should_refuse_a_recipient_holding_more_shares_than_32_bits_count() {
        let error = holding(5, 0, 0)
            .transferred_at(5, Some(&holding(u32::MAX - 4, 0, 0)), 0)
            .expect_err("the recipient cannot take 5 more");
        assert_eq!(
            error,
            FeeShareTransferError::TooManyShares {
                held: u32::MAX - 4,
                shares: 5
            }
        );
        assert!(!error.is_overflow());
        // The most that fits.
        assert!(holding(5, 0, 0)
            .transferred_at(4, Some(&holding(u32::MAX - 4, 0, 0)), 0)
            .is_ok());
    }

    #[test]
    fn should_report_an_amount_that_does_not_fit_as_an_overflow_and_never_panic() {
        // The sender's unclaimed credits do not fit.
        let error = holding(2, 0, 0)
            .transferred_at(1, None, u64::MAX)
            .expect_err("owed does not fit");
        assert_eq!(
            error,
            FeeShareTransferError::Accounting(FeeSharesAccountingError::OwedOverflow)
        );
        assert!(error.is_overflow());
        // The recipient's do not.
        let error = holding(1, u64::MAX, 0)
            .transferred_at(1, Some(&holding(2, 0, 0)), u64::MAX)
            .expect_err("owed does not fit");
        assert!(error.is_overflow());
        // A holding settled above the index is state nothing writes, not an overflow.
        let error = holding(1, 8, 0)
            .transferred_at(1, None, 7)
            .expect_err("settled above the index");
        assert!(!error.is_overflow());
    }

    fn declaration() -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000,
            locked_until: Some(50),
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: Identifier::new([1; 32]),
                    shares: 600,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: Identifier::new([2; 32]),
                    shares: 400,
                    release: Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                        start: 1_000,
                        first_release: 2_000,
                        end: 5_000,
                    })),
                },
            ],
        })
    }

    #[test]
    fn should_lock_nothing_for_an_allocation_without_a_rule_or_an_identity_without_one() {
        let declaration = declaration();
        for now in [0, 1_999, 2_000, u64::MAX] {
            assert_eq!(
                declaration.locked_shares_of(&Identifier::new([1; 32]), now),
                0
            );
            assert_eq!(
                declaration.locked_shares_of(&Identifier::new([9; 32]), now),
                0
            );
        }
    }

    #[test]
    fn should_lock_what_a_release_rule_has_not_freed_yet() {
        let declaration = declaration();
        let partner = Identifier::new([2; 32]);
        // One millisecond before the first release: everything.
        assert_eq!(declaration.locked_shares_of(&partner, 1_999), 400);
        // At the first release a quarter of the time has passed: 100 are free.
        assert_eq!(declaration.locked_shares_of(&partner, 2_000), 300);
        // Midway: half.
        assert_eq!(declaration.locked_shares_of(&partner, 3_000), 200);
        // At the end and after: nothing.
        assert_eq!(declaration.locked_shares_of(&partner, 5_000), 0);
        assert_eq!(declaration.locked_shares_of(&partner, u64::MAX), 0);
    }
}
