use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::state_transitions::stamp_withdrawal_document;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::identity::identity_credit_withdrawal::IdentityCreditWithdrawalTransitionAction;
use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::identity_credit_withdrawal) trait IdentityCreditWithdrawalStateTransitionStateValidationV2 {
    fn transform_into_action_v2<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl IdentityCreditWithdrawalStateTransitionStateValidationV2
    for IdentityCreditWithdrawalTransition
{
    fn transform_into_action_v2<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let mut transfer_key_read_fee = FeeResult::default();
        let result = IdentityCreditWithdrawalTransitionAction::try_from_identity_credit_withdrawal(
            platform.drive,
            tx,
            self,
            block_info,
            &mut transfer_key_read_fee,
            platform_version,
        )?;
        // The keys were read whatever the outcome, so the read is paid whatever the outcome.
        if transfer_key_read_fee != FeeResult::default() {
            execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
                transfer_key_read_fee,
            ));
        }
        if !result.is_valid() {
            // A withdrawal is refused here only after its identity's TRANSFER keys were read. The
            // refusal carries an action, so the identity pays for that read and its nonce moves on.
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                StateTransitionAction::BumpIdentityNonceAction(
                    BumpIdentityNonceAction::from_borrowed_identity_credit_withdrawal_transition(
                        self,
                    ),
                ),
                result.errors,
            ));
        }
        // Only a withdrawal that goes on is signed by the network.
        execution_context.add_operation(ValidationOperation::PerformNetworkThresholdSigning);
        result.map_result(|mut withdrawal| {
            match &mut withdrawal {
                IdentityCreditWithdrawalTransitionAction::V0(withdrawal) => {
                    stamp_withdrawal_document(
                        &mut withdrawal.prepared_withdrawal_document,
                        platform_version,
                    )
                }
            }
            Ok(withdrawal.into())
        })
    }
}
