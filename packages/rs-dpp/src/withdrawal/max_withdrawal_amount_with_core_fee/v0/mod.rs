use crate::balances::credits::CREDITS_PER_DUFF;
use crate::fee::Credits;
use dashcore::transaction::special_transaction::asset_unlock::qualified_asset_unlock::ASSET_UNLOCK_TX_SIZE;
use platform_version::version::PlatformVersion;

/// `max_withdrawal_amount` plus the Core fee of the asset unlock transaction at
/// `core_fee_per_byte`, in credits.
///
/// The rate is clamped to `max_core_fee_per_byte`, as the fee the withdrawal document
/// conversion carves out is (`try_into_asset_unlock_base_transaction_info` 1), so the result
/// is never more than the limit plus the fee the withdrawal pays. The structure validations
/// refuse a rate over that cap by its own rule.
///
/// The sum cannot overflow: the fee of a 190-byte transaction at a `u32` rate is below 2^50
/// credits and the limit is a table constant. Saturating keeps the result a limit should
/// either bound ever change.
pub(super) fn max_withdrawal_amount_with_core_fee_v0(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Credits {
    let system_limits = &platform_version.system_limits;
    let core_fee_per_byte = system_limits
        .max_core_fee_per_byte
        .map_or(core_fee_per_byte, |max_core_fee_per_byte| {
            core_fee_per_byte.min(max_core_fee_per_byte)
        });
    let core_fee = (ASSET_UNLOCK_TX_SIZE as u64)
        .saturating_mul(core_fee_per_byte as u64)
        .saturating_mul(CREDITS_PER_DUFF);
    system_limits.max_withdrawal_amount.saturating_add(core_fee)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dash_to_credits;

    #[test]
    fn should_clamp_the_rate_to_the_core_fee_cap() {
        let platform_version = PlatformVersion::latest();
        let cap = platform_version
            .system_limits
            .max_core_fee_per_byte
            .expect("expected a Core fee cap");

        let at_the_cap = max_withdrawal_amount_with_core_fee_v0(cap, platform_version);
        // 190 bytes at 6765 duffs per byte: 0.0128535 Dash.
        assert_eq!(
            at_the_cap,
            dash_to_credits!(4000) + 1_285_350 * CREDITS_PER_DUFF
        );
        assert_eq!(
            max_withdrawal_amount_with_core_fee_v0(u32::MAX, platform_version),
            at_the_cap
        );
    }
}
