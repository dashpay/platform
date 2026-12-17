mod advanced_structure;
mod basic_structure;
pub(crate) mod public_key_signatures;
mod state;
#[cfg(test)]
mod tests;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::address_funds::PlatformAddress;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use std::collections::BTreeMap;

use crate::execution::validation::state_transition::identity_create_from_addresses::basic_structure::v0::IdentityCreateFromAddressesStateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::identity_create_from_addresses::state::v0::IdentityCreateFromAddressesStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::identity_create_from_addresses::state::v1::IdentityCreateFromAddressesStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::platform_types::platform::PlatformRef;

use crate::rpc::core::CoreRPCLike;

use dpp::prelude::{AddressNonce, ConsensusValidationResult};
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;

use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::identity::identity_create_from_addresses::IdentityCreateFromAddressesTransitionAction;
use drive::state_transition_action::system::bump_address_input_nonces_action::BumpAddressInputNoncesAction;
use drive::state_transition_action::StateTransitionAction;
use crate::execution::validation::state_transition::identity_create_from_addresses::advanced_structure::v0::IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::identity_create_from_addresses::advanced_structure::v1::IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV1;
use crate::execution::validation::state_transition::identity_create_from_addresses::advanced_structure::v2::IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV2;
use crate::execution::validation::state_transition::authorization::{ProofOfPossessionMessage, StateTransitionAuthorization};

/// The action of an identity create from addresses that failed after its inputs were checked:
/// the transition only bumps its input nonces, its inputs keep their whole balances, and the
/// penalty is charged with its fee, which takes it from those balances and books it to the fee
/// pools. The penalty is flat: the user fee increase does not scale it.
///
/// Changed in place in the shipped `advanced_structure` v0 and `state` v0, which set the inputs
/// to the amounts the transition asked to spend (or to the balances left after that spend) minus
/// a penalty that was not booked. No committed block holds a transition that took those paths,
/// so every committed block keeps its results.
fn bump_input_nonces_with_penalty(
    transition: &IdentityCreateFromAddressesTransition,
    action: &IdentityCreateFromAddressesTransitionAction,
    penalty: Credits,
) -> Result<StateTransitionAction, Error> {
    Ok(
        BumpAddressInputNoncesAction::from_failed_identity_create_from_addresses_transition(
            transition, action, penalty,
        )?
        .into(),
    )
}

/// A trait for transforming into an action for the identity create from addresses transition
pub trait StateTransitionActionTransformerForIdentityCreateFromAddressesTransitionV0 {
    /// Transforming into the action
    fn transform_into_action_for_identity_create_from_addresses_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        remaining_address_input_balances: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionActionTransformerForIdentityCreateFromAddressesTransitionV0
    for IdentityCreateFromAddressesTransition
{
    fn transform_into_action_for_identity_create_from_addresses_transition<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        remaining_address_input_balances: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_from_addresses_state_transition
            .transform_into_action
        {
            0 => self.transform_into_action_v0(remaining_address_input_balances),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create from addresses transition: transform_into_action"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for IdentityCreateFromAddressesTransition {
    fn validate_basic_structure(
        &self,
        _network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_from_addresses_state_transition
            .basic_structure
        {
            Some(0) => {
                // There is nothing expensive to add as validation methods to the execution context
                self.validate_basic_structure_v0(platform_version)
            }
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create from addresses transition: validate_basic_structure"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity create from addresses transition: validate_basic_structure"
                    .to_string(),
                known_versions: vec![0],
            })),
        }
    }
}

/// A trait for advanced structure validation after transforming into an action
pub trait StateTransitionStructureKnownInStateValidationForIdentityCreateFromAddressesTransitionV0 {
    /// Validation of the advanced structure. From generation 2 `authorization` verifies the
    /// proofs of possession of the keys; the earlier generations read them from `self`.
    fn validate_advanced_structure_from_state_for_identity_create_from_addresses_transition<'a>(
        &self,
        action: &IdentityCreateFromAddressesTransitionAction,
        message: impl Into<ProofOfPossessionMessage<'a>>,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionStructureKnownInStateValidationForIdentityCreateFromAddressesTransitionV0
    for IdentityCreateFromAddressesTransition
{
    fn validate_advanced_structure_from_state_for_identity_create_from_addresses_transition<'a>(
        &self,
        action: &IdentityCreateFromAddressesTransitionAction,
        message: impl Into<ProofOfPossessionMessage<'a>>,
        authorization: &dyn StateTransitionAuthorization,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_from_addresses_state_transition
            .advanced_structure
        {
            Some(0) => self.validate_advanced_structure_v0(
                action,
                message.into().bytes.into_owned(),
                execution_context,
                platform_version,
            ),
            Some(1) => self.validate_advanced_structure_v1(
                action,
                message.into().bytes.into_owned(),
                execution_context,
                platform_version,
            ),
            Some(2) => self.validate_advanced_structure_v2(
                action,
                message.into(),
                authorization,
                execution_context,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create from addresses transition: validate_advanced_structure_from_state"
                    .to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity create from addresses transition: validate_advanced_structure_from_state"
                    .to_string(),
                known_versions: vec![0, 1, 2],
            })),
        }
    }
}

/// A trait for state validation for the identity create from addresses transition
pub trait StateTransitionStateValidationForIdentityCreateFromAddressesTransitionV0 {
    /// Validate state
    fn validate_state_for_identity_create_from_addresses_transition<C: CoreRPCLike>(
        &self,
        action: IdentityCreateFromAddressesTransitionAction,
        platform: &PlatformRef<C>,
        block_info: &dpp::block::block_info::BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionStateValidationForIdentityCreateFromAddressesTransitionV0
    for IdentityCreateFromAddressesTransition
{
    fn validate_state_for_identity_create_from_addresses_transition<C: CoreRPCLike>(
        &self,
        action: IdentityCreateFromAddressesTransitionAction,
        platform: &PlatformRef<C>,
        block_info: &dpp::block::block_info::BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_create_from_addresses_state_transition
            .state
        {
            0 => self.validate_state_v0(platform, action, execution_context, tx, platform_version),
            1 => self.validate_state_v1(
                platform,
                block_info,
                action,
                execution_context,
                tx,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity create from addresses transition: validate_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
