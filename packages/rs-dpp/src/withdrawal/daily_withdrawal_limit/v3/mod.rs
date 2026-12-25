use crate::fee::Credits;
use crate::withdrawal::daily_withdrawal_limit::v1::daily_withdrawal_limit_v1;
use crate::withdrawal::max_withdrawal_amount_with_core_fee;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// Relative daily withdrawal limit: `daily_withdrawal_limit_percent` (from the protocol
/// version's system limits) of the total credits Platform held a day ago, as in version 2.
///
/// Version 3 differs in the floor. Version 2 never goes below `max_withdrawal_amount`, which
/// is the most one withdrawal reserves where it is selected, so every accepted withdrawal fits
/// the daily limit of a day in which nothing else was pooled. Protocol version 16 applies
/// `max_withdrawal_amount` to a withdrawal's output, so a withdrawal reserves up to that plus
/// its Core fee. Version 3 keeps the same guarantee: its floor is the most one withdrawal may
/// reserve at the highest Core fee rate (`max_withdrawal_amount_with_core_fee` at
/// `max_core_fee_per_byte`).
///
/// While the total credits a day ago are not known (`None`: the history is younger than a
/// day), the flat limit of version 1 applies, as in version 2.
pub fn daily_withdrawal_limit_v3(
    total_credits_in_platform_a_day_ago: Option<Credits>,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    let Some(total_credits_a_day_ago) = total_credits_in_platform_a_day_ago else {
        return Ok(daily_withdrawal_limit_v1());
    };

    let system_limits = &platform_version.system_limits;

    let percent = system_limits
        .daily_withdrawal_limit_percent
        .ok_or_else(|| {
            ProtocolError::CorruptedCodeExecution(
                "daily_withdrawal_limit v3 requires system_limits.daily_withdrawal_limit_percent"
                    .to_string(),
            )
        })?;

    let max_core_fee_per_byte = system_limits.max_core_fee_per_byte.ok_or_else(|| {
        ProtocolError::CorruptedCodeExecution(
            "daily_withdrawal_limit v3 requires system_limits.max_core_fee_per_byte".to_string(),
        )
    })?;
    let floor = max_withdrawal_amount_with_core_fee(max_core_fee_per_byte, platform_version)?;

    // u128 keeps `total * percent` from overflowing for any u64 total.
    let relative_limit = (total_credits_a_day_ago as u128) * (percent as u128) / 100;
    let relative_limit = Credits::try_from(relative_limit)
        .map_err(|_| ProtocolError::Overflow("daily withdrawal limit overflow"))?;

    Ok(relative_limit.max(floor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::balances::credits::CREDITS_PER_DUFF;
    use crate::dash_to_credits;

    /// 4000 Dash plus the Core fee of a 190-byte asset unlock at 6765 duffs per byte.
    fn largest_reserve() -> Credits {
        dash_to_credits!(4000) + 1_285_350 * CREDITS_PER_DUFF
    }

    #[test]
    fn should_return_the_configured_percent_of_the_lagged_total() {
        let platform_version = PlatformVersion::latest();

        assert_eq!(
            daily_withdrawal_limit_v3(Some(dash_to_credits!(30000)), platform_version)
                .expect("expected limit"),
            dash_to_credits!(4500)
        );
        // No fixed cap.
        assert_eq!(
            daily_withdrawal_limit_v3(Some(dash_to_credits!(1000000)), platform_version)
                .expect("expected limit"),
            dash_to_credits!(150000)
        );
    }

    /// The floor is the most any accepted withdrawal reserves, so no withdrawal is larger
    /// than the daily limit of a day in which nothing else was pooled.
    #[test]
    fn should_never_go_below_the_most_one_withdrawal_may_reserve() {
        let platform_version = PlatformVersion::latest();
        let max_core_fee_per_byte = platform_version
            .system_limits
            .max_core_fee_per_byte
            .expect("expected a Core fee cap");

        for total_credits_a_day_ago in [0, dash_to_credits!(2000), dash_to_credits!(20000)] {
            let limit = daily_withdrawal_limit_v3(Some(total_credits_a_day_ago), platform_version)
                .expect("expected limit");
            assert_eq!(limit, largest_reserve());
            for core_fee_per_byte in [1, 5, max_core_fee_per_byte] {
                assert!(
                    max_withdrawal_amount_with_core_fee(core_fee_per_byte, platform_version)
                        .expect("expected the maximum")
                        <= limit
                );
            }
        }
    }

    #[test]
    fn should_apply_the_flat_limit_until_the_lagged_total_is_known() {
        assert_eq!(
            daily_withdrawal_limit_v3(None, PlatformVersion::latest()).expect("expected limit"),
            daily_withdrawal_limit_v1()
        );
    }

    #[test]
    fn should_fail_without_a_configured_percent_or_core_fee_cap() {
        let mut without_percent = PlatformVersion::latest().clone();
        without_percent.system_limits.daily_withdrawal_limit_percent = None;
        assert!(matches!(
            daily_withdrawal_limit_v3(Some(dash_to_credits!(20000)), &without_percent),
            Err(ProtocolError::CorruptedCodeExecution(_))
        ));

        let mut without_cap = PlatformVersion::latest().clone();
        without_cap.system_limits.max_core_fee_per_byte = None;
        assert!(matches!(
            daily_withdrawal_limit_v3(Some(dash_to_credits!(20000)), &without_cap),
            Err(ProtocolError::CorruptedCodeExecution(_))
        ));
    }
}
