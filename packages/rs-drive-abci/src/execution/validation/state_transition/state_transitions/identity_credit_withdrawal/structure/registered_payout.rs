use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::consensus::basic::identity::{
    InvalidCreditWithdrawalTransitionCoreFeeError,
    InvalidIdentityCreditWithdrawalTransitionAmountError,
};
use dpp::state_transition::identity_credit_withdrawal_transition::v2::IdentityCreditWithdrawalTransitionV2;
use dpp::state_transition::identity_credit_withdrawal_transition::MIN_CORE_FEE_PER_BYTE;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::{validate_withdrawal_structure, PayoutError};

pub(in super::super) fn validate_registered_payout_structure(
    transition: &IdentityCreditWithdrawalTransitionV2,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let error = match validate_withdrawal_structure(
        transition.amount,
        transition.core_fee_per_byte,
        platform_version,
    ) {
        Ok(()) => return Ok(SimpleConsensusValidationResult::new()),
        Err(PayoutError::InvalidGrossAmount(_) | PayoutError::MaximumWithdrawalExceeded { .. }) => {
            InvalidIdentityCreditWithdrawalTransitionAmountError::new(
                transition.amount,
                CREDITS_PER_DUFF,
                platform_version.system_limits.max_withdrawal_amount,
            )
            .into()
        }
        Err(PayoutError::InvalidFeeRate(rate)) => {
            InvalidCreditWithdrawalTransitionCoreFeeError::new(rate, MIN_CORE_FEE_PER_BYTE).into()
        }
        Err(
            PayoutError::InvalidCount(_)
            | PayoutError::InvalidScript(_)
            | PayoutError::DuplicateScript(_)
            | PayoutError::InvalidShare { .. }
            | PayoutError::InvalidShareSum(_)
            | PayoutError::AssetUnlockEncoding
            | PayoutError::ArithmeticOverflow
            | PayoutError::FeeConsumesGross { .. }
            | PayoutError::OutputBelowMinimum { .. }
            | PayoutError::MalformedOutputs
            | PayoutError::InvalidOutputSum { .. },
        ) => {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "registered withdrawal stateless validation returned a policy or codec error",
            )));
        }
    };
    Ok(SimpleConsensusValidationResult::new_with_error(error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
    use dpp::consensus::{basic::BasicError, ConsensusError};
    use dpp::dashcore::Network;
    use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;

    #[test]
    fn should_apply_only_stateless_rules_to_a_registered_withdrawal() {
        let version = PlatformVersion::latest();
        let validate = |amount, core_fee_per_byte| {
            IdentityCreditWithdrawalTransition::V2(IdentityCreditWithdrawalTransitionV2 {
                amount,
                core_fee_per_byte,
                ..Default::default()
            })
            .validate_basic_structure(Network::Testnet, version)
            .unwrap()
        };
        assert!(validate(CREDITS_PER_DUFF, 6_765).is_valid());
        for amount in [
            0,
            CREDITS_PER_DUFF + 1,
            version.system_limits.max_withdrawal_amount + CREDITS_PER_DUFF,
        ] {
            assert!(matches!(
                validate(amount, 1).errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(_)
                )]
            ));
        }
        for rate in [0, 4, 10_946] {
            assert!(matches!(
                validate(CREDITS_PER_DUFF, rate).errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidCreditWithdrawalTransitionCoreFeeError(_)
                )]
            ));
        }
    }
}
