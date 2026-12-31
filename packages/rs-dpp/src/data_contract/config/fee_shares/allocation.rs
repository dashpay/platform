use crate::data_contract::config::fee_shares::FeeShareReleaseRule;
use crate::identity::TimestampMillis;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Identifier;
use serde::{Deserialize, Serialize};

/// One allocation of a fee shares declaration: the shares an identity gets when the shares
/// are declared. An unknown key is refused, so a misspelled `release` never leaves the shares
/// free from the start.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone, PartialEq, Eq, DecodeUntrusted)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractFeeShareAllocation {
    /// The identity that gets the shares.
    pub identity: Identifier,
    /// How many shares it gets: at least one.
    pub shares: u32,
    /// The rule that frees the shares over time, `None` for shares free from the start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<FeeShareReleaseRule>,
}

impl ContractFeeShareAllocation {
    /// How many of the allocation's shares its release rule leaves free at the block time
    /// `now`: all of them without a rule, otherwise what the rule frees
    /// ([`FeeShareReleaseRule::free_shares`]). The contract-wide lock is not part of it.
    pub fn free_shares(&self, now: TimestampMillis) -> u32 {
        match &self.release {
            Some(release) => release.free_shares(self.shares, now),
            None => self.shares,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::fee_shares::GradualFeeShareRelease;

    #[test]
    fn should_leave_every_share_free_without_a_release_rule() {
        let allocation = ContractFeeShareAllocation {
            identity: Identifier::new([1; 32]),
            shares: 1_000_000,
            release: None,
        };
        assert_eq!(allocation.free_shares(0), 1_000_000);
        assert_eq!(allocation.free_shares(u64::MAX), 1_000_000);
    }

    #[test]
    fn should_free_what_the_release_rule_frees() {
        let allocation = ContractFeeShareAllocation {
            identity: Identifier::new([1; 32]),
            shares: 1_000,
            release: Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                start: 0,
                first_release: 100,
                end: 400,
            })),
        };
        assert_eq!(allocation.free_shares(99), 0);
        assert_eq!(allocation.free_shares(100), 250);
        assert_eq!(allocation.free_shares(400), 1_000);
    }
}
