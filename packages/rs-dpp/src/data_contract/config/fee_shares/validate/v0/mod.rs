use crate::consensus::basic::contract_moderation::InvalidContractFeeSharesError;
use crate::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use crate::data_contract::config::fee_shares::ContractFeeShares;
use crate::identity::TimestampMillis;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;

impl ContractFeeShares {
    /// Generation 0. The rules, in the order they are checked:
    ///
    /// 1. `total` is from 1 to `SystemLimits::max_contract_fee_shares`;
    /// 2. `lockedUntil`, if there is one, is a time in milliseconds
    ///    ([`implausible_time`]);
    /// 3. there is at least one allocation and at most
    ///    `SystemLimits::max_contract_fee_share_allocations`;
    /// 4. each allocation, in the order written, has at least one share, names an identity no
    ///    earlier one names, and, if it has a release rule, one whose times are in
    ///    milliseconds and which is well formed;
    /// 5. the allocations add up to `total` exactly.
    #[inline(always)]
    pub(super) fn validate_v0(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        match self.first_broken_rule_v0(platform_version) {
            Some(reason) => SimpleConsensusValidationResult::new_with_error(
                InvalidContractFeeSharesError::new(reason).into(),
            ),
            None => SimpleConsensusValidationResult::new(),
        }
    }

    /// The first rule of generation 0 the declaration breaks, `None` when it keeps them all.
    fn first_broken_rule_v0(&self, platform_version: &PlatformVersion) -> Option<String> {
        let limits = &platform_version.system_limits;
        let total = self.total();
        let max_total = limits.max_contract_fee_shares;
        if total == 0 || total > max_total {
            return Some(format!(
                "total is {total}, it must be from 1 to {max_total}"
            ));
        }

        if let Some(reason) = self
            .locked_until()
            .and_then(|time| implausible_time("lockedUntil", time, platform_version))
        {
            return Some(reason);
        }

        let allocations = self.allocations();
        let max_allocations = usize::from(limits.max_contract_fee_share_allocations);
        if allocations.is_empty() {
            return Some("no allocation hands out the shares".to_string());
        }
        if allocations.len() > max_allocations {
            return Some(format!(
                "{} allocations, at most {max_allocations} allowed",
                allocations.len()
            ));
        }

        let mut identities = BTreeSet::new();
        for allocation in allocations {
            let identity = allocation.identity;
            if allocation.shares == 0 {
                return Some(format!("the allocation to {identity} has no share"));
            }
            if !identities.insert(identity) {
                return Some(format!("{identity} has more than one allocation"));
            }
            if let Some(reason) = allocation.release.as_ref().and_then(|release| {
                release
                    .times()
                    .into_iter()
                    .find_map(|(key, time)| implausible_time(key, time, platform_version))
                    .or_else(|| release.validation_error())
            }) {
                return Some(format!("the allocation to {identity}: {reason}"));
            }
        }

        // At most `max_contract_fee_share_allocations` amounts of 32 bits each: the sum fits
        let allocated: u64 = allocations
            .iter()
            .map(|allocation| u64::from(allocation.shares))
            .sum();
        if allocated != u64::from(total) {
            return Some(format!(
                "the allocations add up to {allocated} shares, the total is {total}"
            ));
        }
        None
    }
}

/// Why the time `time` of the declaration's key `key` is refused, `None` for one from
/// `SystemLimits::min_contract_fee_share_time_ms` to
/// `SystemLimits::max_contract_fee_share_time_ms`. The range holds every time in milliseconds
/// a contract can mean, and none of today's in seconds, microseconds or nanoseconds. It says
/// nothing of a wrong date in the right unit, such as one already past. A bound the
/// protocol version does not have holds nothing back; every version that selects this
/// validation has both.
fn implausible_time(
    key: &str,
    time: TimestampMillis,
    platform_version: &PlatformVersion,
) -> Option<String> {
    let limits = &platform_version.system_limits;
    let (Some(min), Some(max)) = (
        limits.min_contract_fee_share_time_ms,
        limits.max_contract_fee_share_time_ms,
    ) else {
        return None;
    };
    (time < min || time > max)
        .then(|| format!("{key} is {time}, it must be a time in milliseconds, from {min} to {max}"))
}

#[cfg(test)]
mod tests {
    use crate::consensus::codes::ErrorWithCode;
    use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use crate::data_contract::config::fee_shares::{
        ContractFeeShareAllocation, ContractFeeShares, FeeShareReleaseRule, GradualFeeShareRelease,
    };
    use crate::validation::SimpleConsensusValidationResult;
    use platform_value::Identifier;
    use platform_version::version::PlatformVersion;

    /// The latest protocol version, which selects fee shares.
    fn platform_version() -> &'static PlatformVersion {
        PlatformVersion::latest()
    }

    fn allocation(identity: u8, shares: u32) -> ContractFeeShareAllocation {
        ContractFeeShareAllocation {
            identity: Identifier::new([identity; 32]),
            shares,
            release: None,
        }
    }

    fn declaration(total: u32, allocations: Vec<ContractFeeShareAllocation>) -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total,
            locked_until: None,
            allocations,
        })
    }

    fn validate(declaration: &ContractFeeShares) -> SimpleConsensusValidationResult {
        declaration
            .validate(platform_version())
            .expect("the version selects a generation")
    }

    /// The one error a refused declaration gives: 10906, with `clause` in its message.
    fn assert_refused(declaration: &ContractFeeShares, clause: &str) {
        let result = validate(declaration);
        assert_eq!(result.errors.len(), 1, "{:?}", result.errors);
        let error = &result.errors[0];
        assert_eq!(error.code(), 10906, "{error:?}");
        assert!(error.to_string().contains(clause), "{error}");
    }

    fn assert_accepted(declaration: &ContractFeeShares) {
        let result = validate(declaration);
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_accept_a_declaration_keeping_every_rule() {
        let mut vesting = allocation(2, 300_000);
        vesting.release = Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
            start: 1_798_761_600_000,
            first_release: 1_830_297_600_000,
            end: 1_924_992_000_000,
        }));
        let mut declaration = declaration(
            1_000_000,
            vec![allocation(1, 600_000), vesting, allocation(3, 100_000)],
        );
        assert_accepted(&declaration);
        let ContractFeeShares::V0(v0) = &mut declaration;
        v0.locked_until = Some(1_798_761_600_000);
        assert_accepted(&declaration);
    }

    #[test]
    fn should_hold_the_total_from_one_to_the_limit() {
        let max = platform_version().system_limits.max_contract_fee_shares;
        assert_eq!(max, 1_000_000);
        assert_accepted(&declaration(1, vec![allocation(1, 1)]));
        assert_accepted(&declaration(max, vec![allocation(1, max)]));
        assert_refused(
            &declaration(0, vec![allocation(1, 1)]),
            "total is 0, it must be from 1 to 1000000",
        );
        assert_refused(
            &declaration(max + 1, vec![allocation(1, max + 1)]),
            "total is 1000001, it must be from 1 to 1000000",
        );
        assert_refused(
            &declaration(u32::MAX, vec![allocation(1, u32::MAX)]),
            "it must be from 1 to 1000000",
        );
    }

    #[test]
    fn should_hold_the_allocations_from_one_to_the_limit() {
        let max = platform_version()
            .system_limits
            .max_contract_fee_share_allocations;
        assert_eq!(max, 64);
        let one_share_each = |count: u16| {
            declaration(
                u32::from(count),
                (0..count).map(|index| allocation(index as u8, 1)).collect(),
            )
        };
        assert_accepted(&one_share_each(max));
        assert_refused(
            &one_share_each(max + 1),
            "65 allocations, at most 64 allowed",
        );
        assert_refused(
            &declaration(10, vec![]),
            "no allocation hands out the shares",
        );
    }

    #[test]
    fn should_refuse_an_identity_named_twice() {
        let twice = declaration(
            10,
            vec![allocation(1, 4), allocation(2, 3), allocation(1, 3)],
        );
        assert_refused(
            &twice,
            &format!("{} has more than one allocation", Identifier::new([1; 32])),
        );
    }

    #[test]
    fn should_refuse_an_allocation_without_a_share() {
        let empty = declaration(10, vec![allocation(1, 10), allocation(2, 0)]);
        assert_refused(
            &empty,
            &format!(
                "the allocation to {} has no share",
                Identifier::new([2; 32])
            ),
        );
    }

    #[test]
    fn should_hold_the_allocations_to_the_total_exactly() {
        assert_refused(
            &declaration(10, vec![allocation(1, 4), allocation(2, 5)]),
            "the allocations add up to 9 shares, the total is 10",
        );
        assert_refused(
            &declaration(10, vec![allocation(1, 6), allocation(2, 5)]),
            "the allocations add up to 11 shares, the total is 10",
        );
        // The largest amounts: the sum is taken in 64 bits and does not wrap
        let largest = declaration(
            1_000_000,
            (0..64).map(|index| allocation(index, u32::MAX)).collect(),
        );
        assert_refused(
            &largest,
            "the allocations add up to 274877906880 shares, the total is 1000000",
        );
    }

    #[test]
    fn should_hold_a_release_rule_to_the_order_of_its_times() {
        let with_release = |start, first_release, end| {
            let mut vesting = allocation(1, 10);
            vesting.release = Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                start,
                first_release,
                end,
            }));
            declaration(10, vec![vesting])
        };
        // Any time in milliseconds will do as the first of the three
        let at = |offset: u64| 1_798_761_600_000 + offset;
        assert_accepted(&with_release(at(1), at(2), at(3)));
        assert_accepted(&with_release(at(2), at(2), at(2)));
        for (start, first_release, end) in [(2, 1, 3), (1, 3, 2), (3, 2, 1)] {
            assert_refused(
                &with_release(at(start), at(first_release), at(end)),
                "a gradual release needs start <= firstRelease <= end",
            );
        }
    }

    /// 1 July 2027 in seconds, microseconds and nanoseconds, and the times just outside the
    /// range: none is taken for a time in milliseconds, whichever key names it.
    #[test]
    fn should_refuse_a_time_that_is_not_in_milliseconds() {
        let limits = &platform_version().system_limits;
        let min = limits.min_contract_fee_share_time_ms.expect("a bound");
        let max = limits.max_contract_fee_share_time_ms.expect("a bound");
        assert_eq!((min, max), (1_000_000_000_000, 9_999_999_999_999));
        let locked_until = |time| {
            let mut declaration = declaration(10, vec![allocation(1, 10)]);
            let ContractFeeShares::V0(v0) = &mut declaration;
            v0.locked_until = Some(time);
            declaration
        };
        let with_release = |start, first_release, end| {
            let mut vesting = allocation(1, 10);
            vesting.release = Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                start,
                first_release,
                end,
            }));
            declaration(10, vec![vesting])
        };

        for time in [min, 1_814_400_000_000, max] {
            assert_accepted(&locked_until(time));
        }
        assert_accepted(&with_release(min, 1_814_400_000_000, max));

        for time in [
            0,
            1_814_400_000,
            min - 1,
            max + 1,
            1_814_400_000_000_000,
            1_814_400_000_000_000_000,
            u64::MAX,
        ] {
            let clause = |key: &str| {
                format!("{key} is {time}, it must be a time in milliseconds, from {min} to {max}")
            };
            assert_refused(&locked_until(time), &clause("lockedUntil"));
            // The unit is what is wrong, so it is named before the order of the times
            assert_refused(&with_release(time, max, max), &clause("start"));
            assert_refused(&with_release(min, time, max), &clause("firstRelease"));
            assert_refused(&with_release(min, min, time), &clause("end"));
        }
    }
}
