use dpp::consensus::basic::identity::{
    InvalidCreditWithdrawalTransitionCoreFeeError,
    InvalidCreditWithdrawalTransitionOutputScriptError,
    InvalidIdentityCreditWithdrawalTransitionAmountError,
    NotImplementedCreditWithdrawalTransitionPoolingError,
};
use dpp::consensus::ConsensusError;

use crate::error::Error;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::{
    IdentityCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::util::is_non_zero_fibonacci_number::is_non_zero_fibonacci_number;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::withdrawal::{max_withdrawal_amount_with_core_fee, Pooling};

pub(in crate::execution::validation::state_transition::state_transitions::identity_credit_withdrawal) trait IdentityCreditWithdrawalStateTransitionStructureValidationV1 {
    fn validate_basic_structure_v1(&self, platform_version: &PlatformVersion) -> Result<SimpleConsensusValidationResult, Error>;
}

impl IdentityCreditWithdrawalStateTransitionStructureValidationV1
    for IdentityCreditWithdrawalTransition
{
    fn validate_basic_structure_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let mut result = SimpleConsensusValidationResult::default();

        // In-place change to a shipped generation, inert: the maximum is read through
        // `max_withdrawal_amount_with_core_fee`, whose gate is `None` at every protocol version
        // up to 15, where it returns `system_limits.max_withdrawal_amount` whatever the rate,
        // the number this check compared against and reported before. Protocol version 16
        // sets the gate and reaches this generation through version 2.
        let max_withdrawal_amount =
            max_withdrawal_amount_with_core_fee(self.core_fee_per_byte(), platform_version)?;

        let amount = self.amount();
        if amount < platform_version.system_limits.min_withdrawal_amount
            || amount > max_withdrawal_amount
        {
            result.add_error(ConsensusError::from(
                InvalidIdentityCreditWithdrawalTransitionAmountError::new(
                    self.amount(),
                    platform_version.system_limits.min_withdrawal_amount,
                    max_withdrawal_amount,
                ),
            ));
        }

        // NOTE: the shielded-withdrawal path (v12) re-validates these same three Core-facing
        // fields — `pooling`, `core_fee_per_byte`, `output_script` — in
        // `dpp .../shielded/shielded_withdrawal_transition/v0/state_transition_validation.rs`,
        // reusing the same error types and `MIN_CORE_FEE_PER_BYTE`. Keep the two in sync (or, if
        // touching both, factor a shared helper).

        // currently we do not support pooling, so we must validate that pooling is `Never`

        if self.pooling() != Pooling::Never {
            result.add_error(NotImplementedCreditWithdrawalTransitionPoolingError::new(
                self.pooling() as u8,
            ));

            return Ok(result);
        }

        // validate core_fee is in fibonacci sequence
        if !is_non_zero_fibonacci_number(self.core_fee_per_byte() as u64) {
            result.add_error(InvalidCreditWithdrawalTransitionCoreFeeError::new(
                self.core_fee_per_byte(),
                MIN_CORE_FEE_PER_BYTE,
            ));

            return Ok(result);
        }

        if let Some(output_script) = self.output_script() {
            // validate output_script types
            if !output_script.is_p2pkh() && !output_script.is_p2sh() {
                result.add_error(InvalidCreditWithdrawalTransitionOutputScriptError::new(
                    output_script.clone(),
                ));
            }
        }

        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use assert_matches::assert_matches;
    use dpp::consensus::basic::BasicError;
    use dpp::dashcore::ScriptBuf;
    use dpp::identity::core_script::CoreScript;
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use platform_version::version::v1::PLATFORM_V1;
    use rand::SeedableRng;

    mod validate_basic_structure_v1 {
        use super::*;
        use rand::prelude::StdRng;

        #[test]
        fn should_return_invalid_result_if_amount_too_low() {
            let amount = 18000;

            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount,
                    core_fee_per_byte: 1,
                    pooling: Default::default(),
                    output_script: None,
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(
                        InvalidIdentityCreditWithdrawalTransitionAmountError {
                            amount: a,
                            min_amount: 190000,
                            max_amount: 50000000000000,
                        },
                    ),
                )] if *a == amount
            );
        }

        #[test]
        fn should_return_invalid_result_if_amount_too_high() {
            let amount = 60000000000000;

            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount,
                    core_fee_per_byte: 1,
                    pooling: Default::default(),
                    output_script: None,
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(
                        InvalidIdentityCreditWithdrawalTransitionAmountError {
                            amount: a,
                            min_amount: 190000,
                            max_amount: 50000000000000,
                        },
                    ),
                )] if *a == amount
            );
        }

        #[test]
        fn should_return_invalid_result_if_pooling_not_never() {
            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount: 200000,
                    core_fee_per_byte: 1,
                    pooling: Pooling::Standard,
                    output_script: None,
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::NotImplementedCreditWithdrawalTransitionPoolingError(err),
                )] if err.pooling() == Pooling::Standard as u8
            );
        }

        #[test]
        fn should_return_invalid_result_if_core_fee_not_fibonacci() {
            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount: 200000,
                    core_fee_per_byte: 0,
                    pooling: Pooling::Never,
                    output_script: None,
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidCreditWithdrawalTransitionCoreFeeError(err)
                )] if err.min_core_fee_per_byte() == 1 && err.core_fee_per_byte() == 0
            );
        }

        #[test]
        fn should_return_invalid_result_if_output_script_is_not_p2pkh_or_p2sh() {
            let output_script = CoreScript::new(ScriptBuf::new());

            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount: 200000,
                    core_fee_per_byte: 1,
                    pooling: Pooling::Never,
                    output_script: Some(output_script.clone()),
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidCreditWithdrawalTransitionOutputScriptError(err)
                )] if err.output_script() == output_script
            );
        }

        #[test]
        fn should_return_valid_result_if_output_script_is_p2pkh() {
            let rng = &mut StdRng::from_entropy();

            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount: 200000,
                    core_fee_per_byte: 1,
                    pooling: Pooling::Never,
                    output_script: Some(CoreScript::random_p2pkh(rng)),
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert!(result.is_valid());
        }

        #[test]
        fn should_return_valid_result_if_output_script_is_p2sh() {
            let rng = &mut StdRng::from_entropy();

            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount: 200000,
                    core_fee_per_byte: 1,
                    pooling: Pooling::Never,
                    output_script: Some(CoreScript::random_p2sh(rng)),
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert!(result.is_valid());
        }

        #[test]
        fn should_return_valid_result_without_output_script() {
            let transition =
                IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: Default::default(),
                    amount: 200000,
                    core_fee_per_byte: 1,
                    pooling: Pooling::Never,
                    output_script: None,
                    nonce: 0,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: Default::default(),
                });

            let platform_version = &PLATFORM_V1;

            let result = transition
                .validate_basic_structure_v1(platform_version)
                .expect("failed to validate basic structure");

            assert!(result.is_valid());
        }
    }
}
