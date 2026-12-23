use crate::fee::Credits;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// What a large withdrawal needs of Platform to be accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LargeWithdrawalRequirement {
    /// The largest amount a withdrawal may reserve whatever Platform holds: the floor of the
    /// Core-anchored withdrawal limit (`core_credit_pool_unlock_limit_floor`).
    pub largest_unconditional_amount: Credits,
    /// The total credits Platform must hold (`large_withdrawal_min_total_credits`).
    pub min_total_credits: Credits,
}

/// What Platform must hold for a withdrawal that reserves `amount` for Core, its Core fee
/// included, to be accepted. `None` where the withdrawal is accepted whatever Platform holds.
///
/// The Core-anchored limit lets Core's credit pool drop by
/// `core_credit_pool_unlock_limit_percent` of its balance per window, and by
/// `core_credit_pool_unlock_limit_floor` at least. A withdrawal within that floor fits the
/// limit of an empty window whatever the pool holds. A larger one fits only a pool the percent
/// of which covers it, and a queued withdrawal cannot be cancelled, so it is accepted only
/// while Platform holds `large_withdrawal_min_total_credits`: well above the pool it needs, so
/// it still fits after the withdrawals accepted around it are paid.
///
/// `None` for every amount where `large_withdrawal_min_total_credits` is `None` (up to
/// protocol version 15, whose largest withdrawal is within the floor).
///
/// # Errors
///
/// `ProtocolError::CorruptedCodeExecution` when a version sets
/// `large_withdrawal_min_total_credits` without a `core_credit_pool_unlock_limit_floor`.
pub fn large_withdrawal_requirement(
    amount: Credits,
    platform_version: &PlatformVersion,
) -> Result<Option<LargeWithdrawalRequirement>, ProtocolError> {
    let system_limits = &platform_version.system_limits;

    let Some(min_total_credits) = system_limits.large_withdrawal_min_total_credits else {
        return Ok(None);
    };

    let largest_unconditional_amount =
        system_limits
            .core_credit_pool_unlock_limit_floor
            .ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution(
                    "large_withdrawal_min_total_credits requires system_limits.core_credit_pool_unlock_limit_floor"
                        .to_string(),
                )
            })?;

    Ok(
        (amount > largest_unconditional_amount).then_some(LargeWithdrawalRequirement {
            largest_unconditional_amount,
            min_total_credits,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dash_to_credits;

    #[test]
    fn should_require_50000_dash_of_a_withdrawal_above_1500_dash() {
        let platform_version = PlatformVersion::latest();
        let requirement = Some(LargeWithdrawalRequirement {
            largest_unconditional_amount: dash_to_credits!(1500),
            min_total_credits: dash_to_credits!(50000),
        });

        for amount in [1, dash_to_credits!(500), dash_to_credits!(1500)] {
            assert_eq!(
                large_withdrawal_requirement(amount, platform_version).expect("expected a result"),
                None
            );
        }
        for amount in [dash_to_credits!(1500) + 1, dash_to_credits!(4000), u64::MAX] {
            assert_eq!(
                large_withdrawal_requirement(amount, platform_version).expect("expected a result"),
                requirement
            );
        }
    }

    #[test]
    fn should_require_nothing_up_to_protocol_version_15() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");

        for amount in [1, dash_to_credits!(500), u64::MAX] {
            assert_eq!(
                large_withdrawal_requirement(amount, version_15).expect("expected a result"),
                None
            );
        }
    }

    /// The largest withdrawal stays within the Core-anchored limit of a Platform at the
    /// minimum: the percent of the minimum covers it.
    #[test]
    fn should_keep_the_largest_withdrawal_within_the_core_anchored_share_of_the_minimum() {
        let system_limits = &PlatformVersion::latest().system_limits;
        let min_total_credits = system_limits
            .large_withdrawal_min_total_credits
            .expect("expected a minimum");
        let percent = system_limits
            .core_credit_pool_unlock_limit_percent
            .expect("expected a percent");

        assert!(min_total_credits / 100 * u64::from(percent) > system_limits.max_withdrawal_amount);
    }

    #[test]
    fn should_fail_without_a_core_anchored_floor() {
        let mut without_floor = PlatformVersion::latest().clone();
        without_floor
            .system_limits
            .core_credit_pool_unlock_limit_floor = None;

        assert!(matches!(
            large_withdrawal_requirement(1, &without_floor),
            Err(ProtocolError::CorruptedCodeExecution(_))
        ));
    }
}
