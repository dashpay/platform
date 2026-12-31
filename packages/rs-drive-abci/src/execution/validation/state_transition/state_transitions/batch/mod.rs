use advanced_structure::v1::DocumentsBatchStateTransitionStructureValidationV1;
use advanced_structure::v2::DocumentsBatchStateTransitionStructureValidationV2;
use advanced_structure::v3::DocumentsBatchStateTransitionStructureValidationV3;
pub(in crate::execution::validation::state_transition::state_transitions) mod action_validation;
pub(in crate::execution::validation::state_transition) use action_validation::token::token_shielded_pool_common::{
    validate_token_pool_anchor_exists, verify_token_pool_bundle,
};
pub(in crate::execution) use action_validation::token::token_shielded_pool_common::charge_drive_operations;
mod contract_actions;
mod contract_code_gate;
mod member;
pub(in crate::execution) use member::{attach_group_digest, prepare_batch_action};
// The code of a contract writes documents and moves tokens by the rules of a batch.
pub(in crate::execution) use action_validation::document::document_permissions::holds_contract_role;
pub(in crate::execution) use contract_actions::{
    judge_contract_action, judge_token_transfer_of_contract,
};
mod advanced_structure;
mod pattern_matching;
pub(in crate::execution) use pattern_matching::charge_pattern_matching;
mod rule_list_reads;
use rule_list_reads::list_reads_bound;
pub(in crate::execution) use rule_list_reads::{
    charge_list_reads, charge_rule_list_reads, rule_list_read_reservation,
};
mod data_triggers;
mod identity_contract_nonce;
mod state;
mod transformer;

// A moderator's document deletion (`contract_user_moderation`) reads the document the way a
// document's own deletion does, billed the same.
pub(in crate::execution::validation::state_transition) use state::v0::fetch_documents::fetch_document_with_id;
// A moderator's field change (protocol version 15) also reads who holds the document's storage.
pub(in crate::execution::validation::state_transition) use state::v0::fetch_documents::fetch_document_with_id_and_storage_flags;
// Check tx reserves, for a create it does not validate the state of, what the block's
// `chooseFirst` check may bill it: its hashes and the competitor scan's budget.
pub(in crate::execution::validation::state_transition) use action_validation::document::document_reference_validation::choose_first_reservation::choose_first_reservation;
// And what the block's `refersTo` lookups may bill it: their hashes, their queries and the
// deletes of the documents they consume.
pub(in crate::execution::validation::state_transition) use action_validation::document::document_reference_validation::reference_lookup_reservation::reference_lookup_reservation;
// Check tx reserves, for an erase it does not validate the state of, the work its refunds cause
// for other identities, which the block's state validation bills.
pub(in crate::execution::validation::state_transition) use action_validation::document::document_erase_transition_action::erase_refund_recipient_reservation;
// And, for a transfer, the read of whether its recipient is an identity (protocol version 16).
pub(in crate::execution::validation::state_transition) use action_validation::document::document_transfer_transition_action::transfer_recipient_reservation;
// And what the block's permission decisions may bill it: the role leaves they read for the
// actor and the totals their rules' conditions read (protocol version 16).
pub(in crate::execution::validation::state_transition) use action_validation::document::document_permissions::permission_reservation::permission_reservation;
// And, for the fee share items (a transfer, the setting of a price and a purchase), the reads
// their state rules make while a block builds their actions.
pub(in crate::execution::validation::state_transition) use transformer::share_transition::share_transition_reservation;
// Moderator field changes and restores judge the document's `propertyConstraints`, with
// the totals after the replace or insertion respectively.
pub(in crate::execution::validation::state_transition) use transformer::v0::property_constraint_aggregates::{
    read_property_constraint_aggregates_for_moderator_change,
    read_property_constraint_aggregates_for_restore,
};

// A moderator's restore puts a document's summed value back in its type's sums, and is held
// to the total the type keeps as a create is.
pub(in crate::execution::validation::state_transition) use action_validation::document::document_type_sum_validation::validate_summed_value_within_type_total;

#[cfg(test)]
mod tests;

use crate::execution::validation::state_transition::authorization::{
    BatchMemberAuthorization, ExecutionInput, StateTransitionAuthorization, TransitionForm,
};
pub(in crate::execution) use contract_code_gate::predicate_reservation;
pub(in crate::execution::validation::state_transition) use contract_code_gate::{
    contract_code_gate, GuardedWrites,
};
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::identity::PartialIdentity;
use dpp::prelude::*;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::StateTransitionAction;
use state::v0::validate_state_v1::validate_state_v1;
use std::collections::BTreeMap;

use drive::grovedb::TransactionArg;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;

use crate::platform_types::platform::{PlatformRef, PlatformStateRef};
use crate::rpc::core::CoreRPCLike;

use crate::execution::validation::state_transition::batch::advanced_structure::v0::DocumentsBatchStateTransitionStructureValidationV0;
use crate::execution::validation::state_transition::batch::identity_contract_nonce::v0::DocumentsBatchStateTransitionIdentityContractNonceV0;
use crate::execution::validation::state_transition::batch::identity_contract_nonce::v1::DocumentsBatchStateTransitionIdentityContractNonceV1;
use crate::execution::validation::state_transition::batch::state::v0::DocumentsBatchStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::batch::state::v1::DocumentsBatchStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::batch::state::v2::DocumentsBatchStateTransitionStateValidationV2;
use crate::execution::validation::state_transition::batch::state::v3::DocumentsBatchStateTransitionStateValidationV3;
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::processor::identity_nonces::StateTransitionIdentityNonceValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::transformer::{
    StateTransitionActionTransformer, StateTransitionSignerAwareActionTransformer,
};
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform_state::PlatformStateV0Methods;

impl ValidationMode {
    /// Returns a bool on whether we should validate that batched transitions are valid against the state
    pub fn should_validate_batch_valid_against_state(&self) -> bool {
        match self {
            ValidationMode::CheckTx => false,
            ValidationMode::RecheckTx => false,
            ValidationMode::Validator => true,
            ValidationMode::NoValidation => false,
        }
    }
}

impl StateTransitionActionTransformer for BatchTransition {
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        // No signer: nothing that depends on the signing key is resolved. Block processing and
        // CheckTx go through `transform_into_action_for_signer`.
        self.transform_into_action_for_signer(
            platform,
            block_info,
            remaining_address_input_balances,
            None,
            validation_mode,
            execution_context,
            tx,
        )
    }
}

impl StateTransitionSignerAwareActionTransformer for BatchTransition {
    fn transform_into_action_for_signer<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        _remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        signer_identity: Option<&PartialIdentity>,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        transform_batch(
            self,
            TransitionForm::Legacy,
            platform,
            block_info,
            signer_identity,
            None,
            validation_mode,
            execution_context,
            tx,
        )
    }
}

/// CheckTx and block execution charge each split shielded document payment before
/// contract resolution. Legacy payments are charged on entry to per-document processing.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution) fn transform_batch<C: CoreRPCLike>(
    batch: &BatchTransition,
    form: TransitionForm,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    signer_identity: Option<&PartialIdentity>,
    opening_balances: Option<&BTreeMap<Identifier, Credits>>,
    validation_mode: ValidationMode,
    execution_context: &mut StateTransitionExecutionContext,
    tx: TransactionArg,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let platform_version = platform.state.current_platform_version()?;

    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .transform_into_action
    {
        // PROTOCOL_VERSION_11 and below: legacy `_v0` drops every
        // transformer-phase fee_result via a local execution_context.
        // Preserved verbatim for chain replay.
        0 => batch.transform_into_action_v0(&platform.into(), block_info, validation_mode, tx),
        // PROTOCOL_VERSION_12+: `_v1` threads the outer execution_context
        // into the transformer so per-transition fees accumulated by
        // `try_from_borrowed_*_with_contract_lookup` are billed to the
        // user instead of being dropped via a local ctx.
        1 => batch.transform_into_action_v1(
            &platform.into(),
            block_info,
            validation_mode,
            execution_context,
            tx,
        ),
        // PROTOCOL_VERSION_14+: when the signing key is bound to a contract
        // group, `_v2` also resolves the contract group memberships of the
        // batch's contracts into the action, so the key is judged from the
        // action.
        2 => batch.transform_into_action_v2(
            &platform.into(),
            block_info,
            signer_identity,
            form,
            opening_balances,
            validation_mode.should_validate_batch_valid_against_state(),
            execution_context,
            tx,
        ),
        // PROTOCOL_VERSION_16+: `_v3` runs `_v2`, each document transition transformed by the
        // per-document generation 1, which a document type's `permissions` change, and for a
        // group-bound key also resolves the memberships of another contract a document action's
        // cost is paid in a token of.
        3 => batch.transform_into_action_v3(
            &platform.into(),
            block_info,
            signer_identity,
            form,
            opening_balances,
            validation_mode.should_validate_batch_valid_against_state(),
            execution_context,
            tx,
        ),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "documents batch transition: transform_into_action".to_string(),
            known_versions: vec![0, 1, 2, 3],
            received: version,
        })),
    }
}

/// Check tx only: transforms the batch validating it against the state, as a block would,
/// whatever the validation mode says. The mode names where validation runs, and check tx leaves
/// the state checks of the transformer to the block; check tx asks for them here for a batch
/// whose signer relies on a gas sponsor (`relies_on_gas_sponsor_to_pay`) or could not pay for a
/// refusal of it (`validate_state_unless_signer_covers_a_refusal`), because nobody could be
/// charged for its failure in a block.
pub(in crate::execution::validation::state_transition) trait BatchTransitionCheckTxStateValidatingTransformer
{
    /// Gas sponsorship starts with transformer v2, so earlier versions have no such batch and
    /// transform as the mode says.
    #[allow(clippy::too_many_arguments)]
    fn transform_into_action_validating_against_state_for_check_tx<C: CoreRPCLike>(
        &self,
        form: TransitionForm,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        signer_identity: Option<&PartialIdentity>,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl BatchTransitionCheckTxStateValidatingTransformer for BatchTransition {
    #[allow(clippy::too_many_arguments)]
    fn transform_into_action_validating_against_state_for_check_tx<C: CoreRPCLike>(
        &self,
        form: TransitionForm,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        signer_identity: Option<&PartialIdentity>,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .transform_into_action
        {
            2 => self.transform_into_action_v2(
                &platform.into(),
                block_info,
                signer_identity,
                form,
                None,
                true,
                execution_context,
                tx,
            ),
            3 => self.transform_into_action_v3(
                &platform.into(),
                block_info,
                signer_identity,
                form,
                None,
                true,
                execution_context,
                tx,
            ),
            _ => transform_batch(
                self,
                form,
                platform,
                block_info,
                signer_identity,
                None,
                validation_mode,
                execution_context,
                tx,
            ),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for BatchTransition {
    fn validate_basic_structure(
        &self,
        _network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        validate_batch_basic_structure(self, None, platform_version)
    }
}

/// Admission has the witnessed legacy batch. Execution supplies the original group
/// digests because its copy of the batch no longer carries spend signatures.
pub(in crate::execution) fn validate_batch_basic_structure(
    batch: &BatchTransition,
    input: Option<&ExecutionInput>,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .basic_structure
    {
        0 => batch
            .validate_base_structure(platform_version)
            .map_err(Error::Protocol),
        1 => batch
            .validate_base_structure_with_group_digests(
                input.map(ExecutionInput::group_actions_digests),
                platform_version,
            )
            .map_err(Error::Protocol),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "documents batch transition: base structure".to_string(),
            known_versions: vec![0, 1],
            received: version,
        })),
    }
}

impl StateTransitionIdentityNonceValidationV0 for BatchTransition {
    fn validate_identity_nonces(
        &self,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        tx: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .revision
        {
            0 => self.validate_identity_contract_nonces_v0(
                platform,
                block_info,
                tx,
                execution_context,
                platform_version,
            ),
            1 => self.validate_identity_contract_nonces_v1(
                platform,
                block_info,
                tx,
                execution_context,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "documents batch transition: revision".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl StateTransitionStructureKnownInStateValidationV0 for BatchTransition {
    fn validate_advanced_structure_from_state(
        &self,
        block_info: &BlockInfo,
        network: Network,
        action: &StateTransitionAction,
        identity: Option<&PartialIdentity>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .advanced_structure
        {
            version @ 0..=3 => {
                let identity =
                    identity.ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "The identity must be known on advanced structure validation",
                    )))?;
                let StateTransitionAction::BatchAction(documents_batch_transition_action) = action
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "action must be a documents batch transition action",
                    )));
                };
                match version {
                    3 => self.validate_advanced_structure_from_state_v3(
                        block_info,
                        network,
                        documents_batch_transition_action,
                        identity,
                        execution_context,
                        platform_version,
                    ),
                    2 => self.validate_advanced_structure_from_state_v2(
                        block_info,
                        network,
                        documents_batch_transition_action,
                        identity,
                        execution_context,
                        platform_version,
                    ),
                    1 => self.validate_advanced_structure_from_state_v1(
                        block_info,
                        network,
                        documents_batch_transition_action,
                        identity,
                        execution_context,
                        platform_version,
                    ),
                    _ => self.validate_advanced_structure_from_state_v0(
                        block_info,
                        network,
                        documents_batch_transition_action,
                        identity,
                        execution_context,
                        platform_version,
                    ),
                }
            }
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "documents batch transition: advanced structure from state".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }

    fn has_advanced_structure_validation_with_state(&self) -> bool {
        true
    }

    fn requires_advanced_structure_validation_with_state_on_check_tx(&self) -> bool {
        true
    }
}

impl StateTransitionStateValidation for BatchTransition {
    fn validate_state<C: CoreRPCLike>(
        &self,
        action: Option<StateTransitionAction>,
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
            .batch_state_transition
            .state
        {
            // This entry point receives a witnessed action, including when admission
            // validates a sponsored batch. Block processing with stripped inputs uses
            // validate_batch_state instead.
            0 | 1 => {
                let action =
                    action.ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "documents batch structure validation should have an action",
                    )))?;
                let StateTransitionAction::BatchAction(documents_batch_transition_action) = action
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "action must be a documents batch transition action",
                    )));
                };
                let platform = PlatformStateRef::from(platform);
                let validated = self.validate_state_v0(
                    documents_batch_transition_action,
                    &platform,
                    block_info,
                    execution_context,
                    validation_mode,
                    tx,
                    platform_version,
                )?;
                // Code runs in blocks alone. Check tx reserves what it may cost instead.
                if validation_mode != ValidationMode::Validator {
                    return Ok(validated);
                }
                contract_code_gate(
                    validated,
                    GuardedWrites::AskTheContract,
                    &platform,
                    block_info,
                    execution_context,
                    tx,
                    platform_version,
                )
            }
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "documents batch transition: validate_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

/// State validation for a block whose processor separates authorization from execution.
/// A validator expecting a witnessed action cannot be used with a stripped batch.
/// As in [`StateTransitionStateValidation::validate_state`], code runs in blocks alone.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution) fn validate_batch_state(
    batch: &BatchTransition,
    form: TransitionForm,
    indices: &[usize],
    authorization: &dyn StateTransitionAuthorization,
    action: Option<StateTransitionAction>,
    platform: &PlatformStateRef,
    validation_mode: ValidationMode,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    tx: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let Some(StateTransitionAction::BatchAction(action)) = action else {
        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "batch state validation requires a batch action",
        )));
    };
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .state
    {
        1 => {
            let validated = validate_state_v1(
                batch,
                form,
                indices,
                authorization,
                action,
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            )?;
            if validation_mode != ValidationMode::Validator {
                return Ok(validated);
            }
            contract_code_gate(
                validated,
                GuardedWrites::AskTheContract,
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            )
        }
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "batch state validation without witnesses".to_string(),
            known_versions: vec![1],
            received: version,
        })),
    }
}

/// The legacy validator receives a witnessed action. A block processing a stripped batch
/// supplies the authorization for this member instead.
pub(crate) enum BatchMemberValidation<'a> {
    LegacyForm(ValidationMode),
    ExecutionInput(BatchMemberAuthorization<'a>),
}

impl From<ValidationMode> for BatchMemberValidation<'_> {
    fn from(mode: ValidationMode) -> Self {
        Self::LegacyForm(mode)
    }
}

impl<'a> From<BatchMemberAuthorization<'a>> for BatchMemberValidation<'a> {
    fn from(member: BatchMemberAuthorization<'a>) -> Self {
        Self::ExecutionInput(member)
    }
}
