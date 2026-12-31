use crate::data_contract::config::fee_shares::ContractFeeShareAllocation;
use crate::identity::TimestampMillis;

/// Getters of a contract's fee shares declaration.
pub trait ContractFeeSharesV0Getters {
    /// The number of shares the contract's owner fee pot is divided into. Fixed for good.
    fn total(&self) -> u32;

    /// The block time, in milliseconds, before which no share of the contract moves, `None`
    /// when the contract sets none.
    fn locked_until(&self) -> Option<TimestampMillis>;

    /// Who gets the shares when they are declared, and under which release rule.
    fn allocations(&self) -> &[ContractFeeShareAllocation];

    /// Whether the contract-wide lock holds every share at the block time `now`: it does
    /// before `locked_until`, and not from it.
    fn is_locked_at(&self, now: TimestampMillis) -> bool;
}
