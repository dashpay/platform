use crate::fee::Credits;
use crate::prelude::UserFeeIncrease;

/// `fee` raised by `user_fee_increase` percent, the way Drive raises the processing component of
/// a fee before it checks that the payer can afford it (`FeeResult::apply_user_fee_increase`).
pub(crate) fn fee_with_user_fee_increase(
    fee: Credits,
    user_fee_increase: UserFeeIncrease,
) -> Credits {
    let additional = u128::from(fee).saturating_mul(u128::from(user_fee_increase)) / 100;
    fee.saturating_add(Credits::try_from(additional).unwrap_or(Credits::MAX))
}

#[cfg(all(test, feature = "fee-distribution"))]
mod tests {
    use super::*;
    use crate::fee::fee_result::FeeResult;

    /// The fee is raised exactly as Drive raises the processing component, and saturates where
    /// it does.
    #[test]
    fn should_raise_a_fee_as_drive_raises_the_processing_component() {
        for fee in [0, 1, 99, 3_976_780, u64::MAX / 3, u64::MAX] {
            for user_fee_increase in [0, 1, 7, 100, 2_000, UserFeeIncrease::MAX] {
                let mut drive = FeeResult::default_with_fees(0, fee);
                drive.apply_user_fee_increase(user_fee_increase);
                assert_eq!(
                    fee_with_user_fee_increase(fee, user_fee_increase),
                    drive.processing_fee,
                    "{fee} raised by {user_fee_increase}"
                );
            }
        }
    }
}
