use crate::data_contract::config::fee_shares::ContractFeeShareAllocation;
use crate::identity::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

/// Format 0 of a contract's fee shares declaration.
///
/// An unknown key is refused, here and in the parts below: a declaration is never changed once
/// a contract holds it, so a misspelled `lockedUntil` must not quietly leave it without the lock
/// for good.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone, PartialEq, Eq, DecodeUntrusted)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractFeeSharesV0 {
    /// The number of shares the contract's owner fee pot is divided into: 1 to
    /// `SystemLimits::max_contract_fee_shares`. Fixed for good.
    pub total: u32,
    /// The block time, in milliseconds, before which no share of the contract moves. Like the
    /// times of a release rule, from `SystemLimits::min_contract_fee_share_time_ms` to
    /// `SystemLimits::max_contract_fee_share_time_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_until: Option<TimestampMillis>,
    /// Who gets the shares: 1 to `SystemLimits::max_contract_fee_share_allocations`
    /// allocations, each to a different identity and of at least one share, adding up to
    /// `total` exactly.
    pub allocations: Vec<ContractFeeShareAllocation>,
}
