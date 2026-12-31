mod v1;

pub(crate) use v1::fee_with_user_fee_increase;

use crate::fee::Credits;
use crate::prelude::UserFeeIncrease;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

/// What a payer has to hold for the fee of a state transition before it is executed: `min_fee`,
/// the minimum fee of the transition, submitted with `user_fee_increase`.
///
/// Drive raises the processing fee it charges by the increase the sender chose and refuses a
/// payer who cannot cover the raised fee. From protocol version 16 the balance pre-checks raise
/// their minimum the same way, so that such a payer is refused by the pre-check, with the amount
/// it would have needed. Before that a pre-check asks for the minimum alone.
///
/// The pre-checks of Drive and a client that sets funds aside both ask here. A client that holds
/// the transition asks
/// [`calculate_min_required_fee_with_user_fee_increase`](crate::state_transition::StateTransitionEstimatedFeeValidation::calculate_min_required_fee_with_user_fee_increase)
/// instead, which starts from the transition's own minimum.
///
/// # Parameters
///
/// * `min_fee` - The minimum fee alone. The credits a transition moves (the amount of a transfer
///   or a withdrawal) are no fee and are not raised: add them to what this returns.
/// * `user_fee_increase` - The increase the transition is submitted with, in percent.
/// * `platform_version` - The version whose rule applies.
///
/// # Returns
///
/// The credits the payer has to hold for the fee.
pub fn min_fee_with_user_fee_increase(
    min_fee: Credits,
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> Result<Credits, ProtocolError> {
    match platform_version
        .dpp
        .state_transitions
        .min_fee_with_user_fee_increase
    {
        0 => Ok(min_fee),
        1 => Ok(fee_with_user_fee_increase(min_fee, user_fee_increase)),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "min_fee_with_user_fee_increase".to_string(),
            known_versions: vec![0, 1],
            received: version,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_raise_the_minimum_from_protocol_version_16_only() {
        let latest = PlatformVersion::latest();
        let shipped = PlatformVersion::get(15).expect("expected protocol version 15");
        for (increase, raised) in [
            (0, 400_000_000),
            (1, 404_000_000),
            (100, 800_000_000),
            (UserFeeIncrease::MAX, 262_540_000_000),
        ] {
            assert_eq!(
                min_fee_with_user_fee_increase(400_000_000, increase, latest).unwrap(),
                raised
            );
            assert_eq!(
                min_fee_with_user_fee_increase(400_000_000, increase, shipped).unwrap(),
                400_000_000
            );
        }
    }
}
