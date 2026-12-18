use crate::fee::Credits;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

mod v0;

/// The most a withdrawal may reserve for Core at `core_fee_per_byte`: the amount the identity,
/// address and shielded withdrawal validations hold a withdrawal to.
///
/// Up to protocol version 15 (`max_withdrawal_amount_with_core_fee` `None`) it is
/// `max_withdrawal_amount` itself, whatever the rate: the limit is on what the withdrawal
/// reserves. From protocol version 14 the Core fee of the asset unlock is carved out of that
/// reserve, so there the output is always below the limit.
///
/// From protocol version 16 (`Some(0)`) the limit is on the output: the reserve may exceed
/// `max_withdrawal_amount` by the Core fee, so a withdrawal that reserves the limit plus its
/// fee pays out the limit exactly.
///
/// # Errors
///
/// `ProtocolError::UnknownVersionMismatch` when the method version is unknown. From `Some(0)`
/// also the error of `asset_unlock_core_fee_duffs`, the owner of the fee, for a version
/// without a Core fee cap.
pub fn max_withdrawal_amount_with_core_fee(
    core_fee_per_byte: u32,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version
        .dpp
        .methods
        .max_withdrawal_amount_with_core_fee
    {
        None => Ok(platform_version.system_limits.max_withdrawal_amount),
        Some(0) => v0::max_withdrawal_amount_with_core_fee_v0(core_fee_per_byte, platform_version),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "max_withdrawal_amount_with_core_fee".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dash_to_credits;
    use crate::withdrawal::core_fee_in_credits;

    /// Up to protocol version 15 the limit is on the reserved amount, at every rate; from
    /// protocol version 16 the Core fee comes on top of it.
    #[test]
    fn should_add_the_core_fee_to_the_largest_withdrawal_only_from_protocol_version_16() {
        let v15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let latest = PlatformVersion::latest();

        for core_fee_per_byte in [1, 5, 6_765] {
            assert_eq!(
                max_withdrawal_amount_with_core_fee(core_fee_per_byte, v15)
                    .expect("expected the v15 maximum"),
                dash_to_credits!(500)
            );
            assert_eq!(
                max_withdrawal_amount_with_core_fee(core_fee_per_byte, latest)
                    .expect("expected the latest maximum"),
                dash_to_credits!(4000)
                    + core_fee_in_credits(core_fee_per_byte).expect("expected the fee")
            );
        }
    }

    #[test]
    fn should_fail_for_an_unknown_method_version() {
        let mut unknown = PlatformVersion::latest().clone();
        unknown.dpp.methods.max_withdrawal_amount_with_core_fee = Some(1);
        assert!(matches!(
            max_withdrawal_amount_with_core_fee(1, &unknown),
            Err(ProtocolError::UnknownVersionMismatch { received: 1, .. })
        ));
    }
}
