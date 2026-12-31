use super::v0::compute_shielded_withdrawal_fee_v0;
use crate::fee::Credits;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// v1 of the shielded **withdrawal** fee formula (protocol version 16):
///
///   `withdrawal_fee = compute_shielded_withdrawal_fee_v0(num_actions)
///                     + fee_version.processing.perform_network_threshold_signing`
///
/// Version 1 changes on version 0 by charging the withdrawal for the threshold signature the
/// validator quorum makes on its asset unlock transaction. Every withdrawal gets one asset
/// unlock transaction of its own and the quorum signs each one, whichever kind of withdrawal
/// queued it, so the charge is flat: it does not grow with the action count. It is the number
/// an identity withdrawal and an address withdrawal pay for the same signature (they add it as
/// `ValidationOperation::PerformNetworkThresholdSigning`), read from the same field of the fee
/// schedule, so the three kinds of withdrawal cannot drift apart.
///
/// The fee is carved from the shielded pool with the rest of the flat fee. The withdrawal
/// document's storage takes its part of it and what is left, this charge included, is booked
/// as processing.
///
/// This is the only formula of the shielded fee family with a version 1. The others
/// (ShieldedTransfer, Unshield and the entry transitions) queue nothing for the quorum to sign
/// and keep their version 0.
pub fn compute_shielded_withdrawal_fee_v1(
    num_actions: usize,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    compute_shielded_withdrawal_fee_v0(num_actions, platform_version)?
        .checked_add(
            platform_version
                .fee_version
                .processing
                .perform_network_threshold_signing,
        )
        .ok_or(ProtocolError::Overflow(
            "shielded withdrawal threshold signing fee overflow",
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_add_one_flat_threshold_signing_charge_to_the_version_0_fee() {
        let platform_version = PlatformVersion::latest();
        let signing = platform_version
            .fee_version
            .processing
            .perform_network_threshold_signing;
        assert!(signing > 0);

        for num_actions in [0usize, 1, 2, 5, 16] {
            let without = compute_shielded_withdrawal_fee_v0(num_actions, platform_version)
                .expect("version 0 withdrawal fee");
            let with = compute_shielded_withdrawal_fee_v1(num_actions, platform_version)
                .expect("version 1 withdrawal fee");
            assert_eq!(
                with,
                without + signing,
                "the signing charge is flat, whatever the action count ({num_actions})"
            );
        }
    }
}
