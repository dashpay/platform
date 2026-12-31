mod tests;
mod transform_into_action;

use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::validation::ConsensusValidationResult;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::address_credit_withdrawal::transform_into_action::v0::AddressCreditWithdrawalStateTransitionTransformIntoActionValidationV0;
use crate::execution::validation::state_transition::address_credit_withdrawal::transform_into_action::v1::AddressCreditWithdrawalStateTransitionTransformIntoActionValidationV1;
use crate::execution::validation::state_transition::address_credit_withdrawal::transform_into_action::v2::AddressCreditWithdrawalStateTransitionTransformIntoActionValidationV2;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

use crate::platform_types::platform_state::PlatformStateV0Methods;

/// A trait to transform into an action for address credit withdrawal
pub trait StateTransitionAddressCreditWithdrawalTransitionActionTransformer {
    /// Transform into an action for address credit withdrawal
    ///
    /// # Parameters
    /// - `platform`: the platform, whose state names the protocol version in force.
    /// - `block_info`: the block the withdrawal is executed in.
    /// - `inputs_with_remaining_balance`: the validated inputs, with what each keeps.
    /// - `execution_context`: takes the charge for the quorum's threshold signature from
    ///   version 2 (protocol version 16). Versions 0 and 1 charge none and do not receive it.
    ///
    /// # Returns
    /// The withdrawal action, or the consensus errors that refuse it.
    fn transform_into_action_for_address_credit_withdrawal_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        execution_context: &mut StateTransitionExecutionContext,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionAddressCreditWithdrawalTransitionActionTransformer
    for AddressCreditWithdrawalTransition
{
    fn transform_into_action_for_address_credit_withdrawal_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        execution_context: &mut StateTransitionExecutionContext,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .address_credit_withdrawal
            .transform_into_action
        {
            0 => self.transform_into_action_v0(
                block_info,
                inputs_with_remaining_balance,
                platform_version,
            ),
            1 => self.transform_into_action_v1(
                block_info,
                inputs_with_remaining_balance,
                platform_version,
            ),
            2 => self.transform_into_action_v2(
                block_info,
                inputs_with_remaining_balance,
                execution_context,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "address credit withdrawal transition: transform_into_action".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}
