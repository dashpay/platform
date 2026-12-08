use crate::fee::Credits;
use crate::identity::convert_duffs_to_credits;
use crate::withdrawal::asset_unlock_core_fee_duffs;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// `max_withdrawal_amount` plus the Core fee of the asset unlock transaction at
/// `core_fee_per_byte`, in credits.
///
/// The fee is the one the withdrawal document conversion carves out of the reserve
/// (`try_into_asset_unlock_base_transaction_info` 1), read from the function that conversion
/// reads it from, `asset_unlock_core_fee_duffs`: the rate clamped to `max_core_fee_per_byte`.
/// The result is therefore the limit plus the fee the withdrawal pays, whatever that fee
/// becomes. The structure validations refuse a rate over that cap by its own rule.
///
/// # Errors
///
/// As `asset_unlock_core_fee_duffs`, for a version without a Core fee cap: such a version
/// does not carve the fee out of the reserve, so no fee comes on top of the limit there.
/// `ProtocolError::Overflow` when the sum does not fit, which no table reaches: the fee of a
/// 190-byte transaction at a `u32` rate is below 2^50 credits.
pub(super) fn max_withdrawal_amount_with_core_fee_v0(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    let core_fee = convert_duffs_to_credits(asset_unlock_core_fee_duffs(
        core_fee_per_byte,
        platform_version,
    )?)?;
    platform_version
        .system_limits
        .max_withdrawal_amount
        .checked_add(core_fee)
        .ok_or(ProtocolError::Overflow(
            "largest withdrawal plus its Core fee overflow",
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::balances::credits::CREDITS_PER_DUFF;
    use crate::dash_to_credits;

    #[test]
    fn should_clamp_the_rate_to_the_core_fee_cap() {
        let platform_version = PlatformVersion::latest();
        let cap = platform_version
            .system_limits
            .max_core_fee_per_byte
            .expect("expected a Core fee cap");

        let at_the_cap = max_withdrawal_amount_with_core_fee_v0(cap, platform_version)
            .expect("expected the maximum at the cap");
        // 190 bytes at 6765 duffs per byte: 0.0128535 Dash.
        assert_eq!(
            at_the_cap,
            dash_to_credits!(4000) + 1_285_350 * CREDITS_PER_DUFF
        );
        assert_eq!(
            max_withdrawal_amount_with_core_fee_v0(u32::MAX, platform_version)
                .expect("expected the maximum above the cap"),
            at_the_cap
        );
    }

    /// The fee on top of the limit is the fee the withdrawal document conversion carves out,
    /// at every rate a withdrawal may carry and above the cap.
    #[test]
    fn should_add_the_fee_the_asset_unlock_conversion_carves_out() {
        let platform_version = PlatformVersion::latest();

        for core_fee_per_byte in [1, 5, 6_765, 10_946, u32::MAX] {
            let carved_out = asset_unlock_core_fee_duffs(core_fee_per_byte, platform_version)
                .expect("expected the fee of the conversion");
            assert_eq!(
                max_withdrawal_amount_with_core_fee_v0(core_fee_per_byte, platform_version)
                    .expect("expected the maximum"),
                platform_version.system_limits.max_withdrawal_amount
                    + carved_out * CREDITS_PER_DUFF
            );
        }
    }

    /// Without a Core fee cap the conversion has no fee to carve out, and neither has this.
    #[test]
    fn should_fail_without_a_core_fee_cap_as_the_asset_unlock_conversion_does() {
        let mut without_cap = PlatformVersion::latest().clone();
        without_cap.system_limits.max_core_fee_per_byte = None;

        assert!(asset_unlock_core_fee_duffs(1, &without_cap).is_err());
        assert!(max_withdrawal_amount_with_core_fee_v0(1, &without_cap).is_err());
    }
}
