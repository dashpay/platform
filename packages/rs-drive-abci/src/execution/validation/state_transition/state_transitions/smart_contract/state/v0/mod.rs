mod call;
mod code;
mod key_bounds;
mod network_action;
mod subject;
mod versions;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::signing_key_bounds::SigningKeyBounds;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::DataContractNotPresentError;
use dpp::consensus::ConsensusError;
use dpp::prelude::ConsensusValidationResult;
use dpp::smart_contract::action::SmartContractAction;
use dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::state_transition::{StateTransitionHasUserFeeIncrease, StateTransitionOwned};
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::contract::smart_contract::{
    SmartContractEffect, SmartContractTransitionAction, SmartContractTransitionActionV0,
};
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;
use subject::{Stop, Subject};

pub(in crate::execution::validation::state_transition::state_transitions::smart_contract) trait SmartContractStateTransitionStateValidationV0
{
    fn transform_into_action_v0<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        validation_mode: ValidationMode,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl SmartContractStateTransitionStateValidationV0 for SmartContractTransition {
    /// Reads the contract and what is kept about its code, and settles what the action does:
    /// which records it writes, or which version of the code it runs. No code runs here, so the
    /// mempool refuses what a block refuses for any other reason than what the code did.
    ///
    /// Every refusal, a contract that does not exist included, is paid for by bumping the
    /// signer's nonce for the contract.
    fn transform_into_action_v0<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        validation_mode: ValidationMode,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let contract_id = self.data_contract_id();
        let (contract_fee, contract) = platform.drive.get_contract_with_fetch_info_and_fee(
            contract_id.to_buffer(),
            Some(&block_info.epoch),
            false,
            tx,
            platform_version,
        )?;
        // Billed from the fee this call returns: the one a cached contract carries differs from
        // node to node.
        let contract_fee =
            contract_fee.ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "fee must exist for the contract fetch of a smart contract transition",
            )))?;
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(contract_fee));

        let settled = match contract {
            Some(contract) => {
                let mut subject = Subject::read(
                    self,
                    contract,
                    platform.drive,
                    block_info,
                    tx,
                    platform_version,
                )?;
                let settled = settle(
                    &mut subject,
                    self.action(),
                    execution_context.signing_key_bounds(),
                    validation_mode,
                );
                // What was read and checked is billed whatever came of it.
                execution_context.add_operations(subject.costs()?);
                match settled {
                    Ok(effect) => Ok(effect),
                    Err(Stop::Refused(error)) => Err(error),
                    Err(Stop::Fault(error)) => return Err(error),
                }
            }
            None => Err(ConsensusError::from(DataContractNotPresentError::new(
                contract_id,
            ))),
        };

        Ok(match settled {
            Ok(effect) => ConsensusValidationResult::new_with_data(
                SmartContractTransitionAction::V0(SmartContractTransitionActionV0 {
                    signer_id: self.owner_id(),
                    data_contract_id: contract_id,
                    identity_contract_nonce: self.identity_contract_nonce(),
                    user_fee_increase: self.user_fee_increase(),
                    effect,
                })
                .into(),
            ),
            Err(error) => ConsensusValidationResult::new_with_data_and_errors(
                StateTransitionAction::BumpIdentityDataContractNonceAction(
                    BumpIdentityDataContractNonceAction::from_borrowed_smart_contract_transition(
                        self,
                    ),
                ),
                vec![error],
            ),
        })
    }
}

fn settle(
    subject: &mut Subject,
    action: &SmartContractAction,
    signing_key_bounds: Option<&SigningKeyBounds>,
    validation_mode: ValidationMode,
) -> Result<SmartContractEffect, Stop> {
    match action {
        SmartContractAction::Call(call) => {
            if let Some(key) = signing_key_bounds {
                subject.require_within_key_bounds(key, call)?;
            }
            subject.call(call)
        }
        SmartContractAction::Deposit(deposit) => subject.deposit(deposit),
        SmartContractAction::StoreCode(upload) => subject.store_code(upload, validation_mode),
        SmartContractAction::Deploy(deployment) => subject.deploy(deployment, validation_mode),
        SmartContractAction::CancelPendingVersion { version } => {
            subject.cancel_pending_version(*version)
        }
        SmartContractAction::SetVersionStatus { version, status } => {
            subject.set_version_status(*version, *status)
        }
        SmartContractAction::CancelJob { job_id } => subject.cancel_job(*job_id),
        SmartContractAction::ProposeNetworkAction { network_action } => {
            subject.propose_network_action(network_action)
        }
    }
}
