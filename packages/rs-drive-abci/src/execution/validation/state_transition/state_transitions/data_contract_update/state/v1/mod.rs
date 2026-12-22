use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::contract_moderation::ContractModeratorIdentityNotFoundError;
use dpp::consensus::state::smart_contract::ContractManagementNotAllowedError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::v2::DataContractConfigGettersV2;
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::prelude::ConsensusValidationResult;
use dpp::smart_contract::abi::manifest::UpdatePolicy;
use dpp::smart_contract::state::{ContractExecutionState, ContractManagementRefusal};
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::validate_contract_not_wiped::{
    fetch_execution_state_of_contract, refuse_if_wiped,
};
use crate::execution::validation::state_transition::common::validate_identity_exists::validate_identity_exists;
use crate::execution::validation::state_transition::data_contract_common::data_contract_reference_validation::validate_data_contract_references;
use crate::execution::validation::state_transition::state_transitions::data_contract_update::state::v0::DataContractUpdateStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_update) trait DataContractUpdateStateTransitionStateValidationV1
{
    fn validate_state_v1<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl DataContractUpdateStateTransitionStateValidationV1 for DataContractUpdateTransition {
    fn validate_state_v1<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        // Before protocol version 17 there is no such contract, and nothing is read.
        let state_of_code = fetch_execution_state_of_contract(
            platform.drive,
            self.data_contract().id(),
            block_info,
            execution_context,
            tx,
            platform_version,
        )?;
        let is_wiped = state_of_code.as_ref().is_some_and(|state| state.v0().wiped);
        let wiped = refuse_if_wiped(self.data_contract().id(), is_wiped);
        if !wiped.is_valid() {
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                StateTransitionAction::BumpIdentityDataContractNonceAction(
                    BumpIdentityDataContractNonceAction::from_borrowed_data_contract_update_transition(
                        self,
                    ),
                ),
                wiped.errors,
            ));
        }

        let action = self.validate_state_v0::<C>(
            platform,
            block_info,
            validation_mode,
            execution_context,
            tx,
            platform_version,
        )?;

        if !action.is_valid() {
            return Ok(action);
        }

        // The updated contract may add document types or properties carrying
        // reference declarations, so they are re-validated on every update
        let StateTransitionAction::DataContractUpdateAction(update_action) =
            action.data_as_borrowed()?
        else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "a valid data contract update state validation must contain an update action",
            )));
        };
        let contract = update_action.data_contract_ref();

        if let Some(state_of_code) = &state_of_code {
            if breaks_a_promise_of_the_code(
                contract,
                state_of_code,
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            )? {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    StateTransitionAction::BumpIdentityDataContractNonceAction(
                        BumpIdentityDataContractNonceAction::from_borrowed_data_contract_update_transition(
                            self,
                        ),
                    ),
                    vec![ContractManagementNotAllowedError::new(
                        contract.id(),
                        ContractManagementRefusal::DocumentTypesPromised,
                    )
                    .into()],
                ));
            }
        }

        let reference_result = validate_data_contract_references(
            contract,
            platform.drive,
            block_info,
            execution_context,
            tx,
            platform_version,
        )?;

        if !reference_result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                StateTransitionAction::BumpIdentityDataContractNonceAction(
                    BumpIdentityDataContractNonceAction::from_borrowed_data_contract_update_transition(
                        self,
                    ),
                ),
                reference_result.errors,
            ));
        }

        // Contract moderation: an identity the update names as a moderator must exist. One
        // that does not can never sign a moderation, so naming it is a mistake, caught here
        // once rather than in every feature that will read the set. Each lookup is billed; a
        // miss is paid like the one above. The stored contract is only read, and billed, for
        // an update that got this far.
        let contract_id = contract.id();
        let added_moderators = moderators_added_by_the_update(
            contract,
            platform,
            block_info,
            execution_context,
            tx,
            platform_version,
        )?;
        for moderator_id in &added_moderators {
            if !validate_identity_exists(
                platform.drive,
                moderator_id,
                execution_context,
                tx,
                platform_version,
            )? {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    StateTransitionAction::BumpIdentityDataContractNonceAction(
                        BumpIdentityDataContractNonceAction::from_borrowed_data_contract_update_transition(
                            self,
                        ),
                    ),
                    vec![ContractModeratorIdentityNotFoundError::new(contract_id, *moderator_id)
                        .into()],
                ));
            }
        }

        Ok(action)
    }
}

/// Whether the update changes a document type a contract with code promised to keep.
///
/// The code depends on the document types: one more required property is enough to stop it. An
/// update takes effect at once and asks nobody, so a contract keeps them as they are if its active
/// version is never replaced or approves what replaces it, or if it ever promised notice. New ones
/// may be added, unless creating one consumes a document of the others: that deletes it without
/// asking the code, which may guard it.
fn breaks_a_promise_of_the_code<C: CoreRPCLike>(
    contract: &DataContract,
    state_of_code: &ContractExecutionState,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    tx: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<bool, Error> {
    let Some(active_version) = state_of_code.v0().active_version else {
        return Ok(false);
    };
    let contract_id = contract.id();
    let mut reads = vec![];
    if state_of_code.v0().notice_ms == 0 {
        let version = platform
            .drive
            .fetch_executable_version(
                contract_id,
                active_version,
                tx,
                &mut reads,
                platform_version,
            )?
            .ok_or_else(|| {
                ExecutionError::CorruptedDriveResponse(format!(
                    "active version {active_version} of contract {contract_id} is not stored"
                ))
            })?;
        let fee =
            platform
                .drive
                .calculate_fee(None, Some(reads), &block_info.epoch, platform_version)?;
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
        if version.manifest().policy().update == UpdatePolicy::Owner {
            return Ok(false);
        }
    }

    let (fee, stored) = platform.drive.get_contract_with_fetch_info_and_fee(
        contract_id.to_buffer(),
        Some(&block_info.epoch),
        false,
        tx,
        platform_version,
    )?;
    if let Some(fee) = fee {
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    }
    let stored = stored.ok_or_else(|| {
        ExecutionError::CorruptedDriveResponse(format!("contract {contract_id} is not stored"))
    })?;
    let updated = contract.document_schemas();
    let changes_a_type = stored
        .contract
        .document_schemas()
        .into_iter()
        .any(|(name, schema)| updated.get(&name) != Some(&schema));
    let changes_a_definition = stored.contract.schema_defs().is_some_and(|definitions| {
        definitions.iter().any(|(name, definition)| {
            contract.schema_defs().and_then(|updated| updated.get(name)) != Some(definition)
        })
    });
    let kept = stored.contract.document_types();
    let consumes_what_is_kept = contract
        .document_types()
        .iter()
        .filter(|(name, _)| !kept.contains_key(*name))
        .flat_map(|(_, added)| added.as_ref().consumable_document_type_names())
        .any(|consumed| kept.contains_key(consumed));
    Ok(changes_a_type || changes_a_definition || consumes_what_is_kept)
}

/// The moderator identities `contract` names that the stored contract does not, the owner
/// left out (it signed this transition, so it exists). The ones the stored contract names
/// were checked when they were added, and identities are never removed, so they are not
/// looked up again. The read of the stored contract is billed like every other read here, from
/// the fee the fetch returns (never from the fee a cached fetch info carries, which depends on
/// the node's cache), whether it was served from the cache or from disk.
fn moderators_added_by_the_update<C: CoreRPCLike>(
    contract: &DataContract,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    tx: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Vec<Identifier>, Error> {
    let Some(named) = contract
        .config()
        .moderation()
        .and_then(|moderation| moderation.moderators.identity_ids())
    else {
        return Ok(vec![]);
    };

    let (fee, stored) = platform.drive.get_contract_with_fetch_info_and_fee(
        contract.id().to_buffer(),
        Some(&block_info.epoch),
        false,
        tx,
        platform_version,
    )?;
    if let Some(fee) = fee {
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    }
    let already_named = |identity_id: &Identifier| {
        stored.as_ref().is_some_and(|stored| {
            stored
                .contract
                .config()
                .moderation()
                .is_some_and(|moderation| moderation.moderators.names(identity_id))
        })
    };

    let owner_id = contract.owner_id();
    Ok(named
        .iter()
        .filter(|id| **id != owner_id && !already_named(id))
        .copied()
        .collect())
}
