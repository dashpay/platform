mod basic_structure;
mod identity_contract_nonce;
mod state;
#[cfg(test)]
pub(crate) mod tests;

use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

use drive::grovedb::TransactionArg;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;

use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

use crate::execution::validation::state_transition::common::validate_contract_not_wiped::validate_contract_not_wiped;
use crate::execution::validation::state_transition::contract_user_moderation::basic_structure::v0::ContractUserModerationStateTransitionStructureValidationV0;
use crate::execution::validation::state_transition::contract_user_moderation::state::v0::ContractUserModerationStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::contract_user_moderation::state::v1::ContractUserModerationStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::transformer::StateTransitionActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform_state::PlatformStateV0Methods;

impl StateTransitionActionTransformer for ContractUserModerationTransition {
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        _remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        _validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        // Before protocol version 17 there is no such contract, and nothing is read.
        let result = validate_contract_not_wiped(
            platform.drive,
            self.data_contract_id(),
            block_info,
            execution_context,
            tx,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                StateTransitionAction::BumpIdentityDataContractNonceAction(
                    BumpIdentityDataContractNonceAction::from_borrowed_contract_user_moderation_transition(
                        self,
                    ),
                ),
                result.errors,
            ));
        }

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_user_moderation_state_transition
            .transform_into_action
        {
            0 => self.transform_into_action_v0(
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            ),
            1 => self.transform_into_action_v1(
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "contract user moderation transition: transform_into_action".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for ContractUserModerationTransition {
    fn validate_basic_structure(
        &self,
        _network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_user_moderation_state_transition
            .basic_structure
        {
            Some(0) => self.validate_basic_structure_v0(platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "contract user moderation transition: validate_basic_structure".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "contract user moderation transition: validate_basic_structure".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}

impl StateTransitionStateValidation for ContractUserModerationTransition {
    fn validate_state<C: CoreRPCLike>(
        &self,
        _action: Option<StateTransitionAction>,
        platform: &PlatformRef<C>,
        validation_mode: ValidationMode,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .contract_user_moderation_state_transition
            .state
        {
            // The state validation is the transformation: the contract and the target's
            // status are read and checked while the action that carries them is built. So it
            // runs the generation of the transformation the version tables select, which at
            // every protocol version before 15 is generation 0.
            0 => self.transform_into_action(
                platform,
                block_info,
                &None,
                validation_mode,
                execution_context,
                tx,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "contract user moderation transition: validate_state".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
