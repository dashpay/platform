use super::v1::AddressCreditWithdrawalStateTransitionTransformIntoActionValidationV1;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::prelude::{AddressNonce, ConsensusValidationResult};
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::version::PlatformVersion;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

pub(in crate::execution::validation::state_transition::state_transitions::address_credit_withdrawal) trait AddressCreditWithdrawalStateTransitionTransformIntoActionValidationV2
{
    fn transform_into_action_v2(
        &self,
        block_info: &BlockInfo,
        inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl AddressCreditWithdrawalStateTransitionTransformIntoActionValidationV2
    for AddressCreditWithdrawalTransition
{
    /// Version 2 (protocol version 16) changes on version 1 by charging the withdrawal for the
    /// threshold signature the validator quorum makes on its asset unlock transaction
    /// (`fee_version.processing.perform_network_threshold_signing`), as an identity withdrawal
    /// is charged. Every withdrawal gets one asset unlock transaction of its own and the quorum
    /// signs each one, whichever kind of withdrawal queued it.
    fn transform_into_action_v2(
        &self,
        block_info: &BlockInfo,
        inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let result = self.transform_into_action_v1(
            block_info,
            inputs_with_remaining_balance,
            platform_version,
        )?;
        if result.is_valid() {
            // Only a withdrawal that goes on is signed by the network.
            execution_context.add_operation(ValidationOperation::PerformNetworkThresholdSigning);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::address_funds::AddressFundsFeeStrategyStep;
    use dpp::identity::core_script::CoreScript;
    use dpp::state_transition::address_credit_withdrawal_transition::v0::AddressCreditWithdrawalTransitionV0;
    use dpp::version::DefaultForPlatformVersion;
    use dpp::withdrawal::Pooling;

    fn transition(output: Option<(PlatformAddress, Credits)>) -> AddressCreditWithdrawalTransition {
        AddressCreditWithdrawalTransition::V0(AddressCreditWithdrawalTransitionV0 {
            inputs: BTreeMap::from([(PlatformAddress::P2pkh([1; 20]), (0, 2_000_000))]),
            output,
            fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            core_fee_per_byte: 1,
            pooling: Pooling::Never,
            output_script: CoreScript::new_p2pkh([5; 20]),
            user_fee_increase: 0,
            input_witnesses: vec![],
        })
    }

    fn signing_charges(context: &StateTransitionExecutionContext) -> usize {
        context
            .operations_slice()
            .iter()
            .filter(|op| matches!(op, ValidationOperation::PerformNetworkThresholdSigning))
            .count()
    }

    #[test]
    fn should_charge_one_threshold_signature_for_a_withdrawal_that_goes_on() {
        let platform_version = PlatformVersion::latest();
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");

        let result = transition(None)
            .transform_into_action_v2(
                &BlockInfo::default(),
                BTreeMap::from([(PlatformAddress::P2pkh([1; 20]), (1, 0))]),
                &mut context,
                platform_version,
            )
            .expect("v2 transform");

        assert!(result.is_valid());
        assert_eq!(signing_charges(&context), 1);
    }

    #[test]
    fn should_never_charge_threshold_signing_on_a_refusal() {
        let platform_version = PlatformVersion::latest();
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("execution context");

        // The output takes more than the inputs hold, which the action refuses.
        let result = transition(Some((PlatformAddress::P2pkh([2; 20]), 3_000_000)))
            .transform_into_action_v2(
                &BlockInfo::default(),
                BTreeMap::from([(PlatformAddress::P2pkh([1; 20]), (1, 0))]),
                &mut context,
                platform_version,
            )
            .expect("v2 transform");

        assert!(!result.is_valid());
        assert_eq!(signing_charges(&context), 0);
    }
}
