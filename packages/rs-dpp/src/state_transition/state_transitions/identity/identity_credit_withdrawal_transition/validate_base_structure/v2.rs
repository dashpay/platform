use crate::consensus::basic::identity::InvalidIdentityCreditWithdrawalTransitionAmountError;
use crate::consensus::ConsensusError;

use crate::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use crate::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::withdrawal::{
    max_withdrawal_amount_with_core_fee, min_withdrawal_amount_with_core_fee,
    validate_core_fee_per_byte_cap,
};
use crate::ProtocolError;

impl IdentityCreditWithdrawalTransition {
    /// The v1 rules plus the protocol version 14 cap on `core_fee_per_byte` and a minimum that
    /// leaves `min_withdrawal_amount` above the Core fee, since from v14 that fee is carved out
    /// of the withdrawn amount instead of being drawn from the Core credit pool on top of it.
    pub(super) fn validate_base_structure_v2(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result = self.validate_base_structure_v1(platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        let result = validate_core_fee_per_byte_cap(self.core_fee_per_byte(), platform_version);
        if !result.is_valid() {
            return Ok(result);
        }

        let minimum_amount =
            min_withdrawal_amount_with_core_fee(self.core_fee_per_byte(), platform_version);
        if self.amount() < minimum_amount {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                // In-place change to a shipped generation, inert: the maximum this error
                // reports is read through `max_withdrawal_amount_with_core_fee`, which is
                // `system_limits.max_withdrawal_amount` at every protocol version up to 15.
                ConsensusError::from(InvalidIdentityCreditWithdrawalTransitionAmountError::new(
                    self.amount(),
                    minimum_amount,
                    max_withdrawal_amount_with_core_fee(
                        self.core_fee_per_byte(),
                        platform_version,
                    )?,
                )),
            ));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use crate::withdrawal::Pooling;
    use assert_matches::assert_matches;

    fn transition(amount: u64, core_fee_per_byte: u32) -> IdentityCreditWithdrawalTransition {
        IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
            identity_id: Default::default(),
            amount,
            core_fee_per_byte,
            pooling: Pooling::Never,
            output_script: None,
            nonce: 0,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        })
    }

    #[test]
    fn should_enforce_core_fee_limit_and_output_floor() {
        let platform_version = PlatformVersion::latest();

        assert_matches!(
            transition(3_000_000, 10_946)
                .validate_base_structure_v2(platform_version)
                .expect("validation")
                .errors
                .as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidCreditWithdrawalTransitionCoreFeeError(_)
            )]
        );
        assert_matches!(
            transition(1_286_349_999, 6_765)
                .validate_base_structure_v2(platform_version)
                .expect("validation")
                .errors
                .as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(_)
            )]
        );
        assert!(transition(1_286_350_000, 6_765)
            .validate_base_structure_v2(platform_version)
            .expect("validation")
            .is_valid());
    }

    #[test]
    fn should_report_an_out_of_range_amount_once() {
        assert_matches!(
            transition(1, 1)
                .validate_base_structure_v2(PlatformVersion::latest())
                .expect("validation")
                .errors
                .as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(_)
            )]
        );
    }
}
