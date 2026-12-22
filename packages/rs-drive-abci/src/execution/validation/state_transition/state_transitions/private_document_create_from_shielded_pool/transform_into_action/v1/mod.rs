use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::common::validate_contract_not_wiped::validate_contract_not_wiped_for_flat_fee;
use crate::execution::validation::state_transition::private_document_create_from_shielded_pool::transform_into_action::v0::{
    action_appending_to, checked_pool_balance, checked_target,
};
use dpp::consensus::basic::document::DocumentCreationNotAllowedError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::shielded::private_document_create_from_shielded_pool::v0::PrivateDocumentEntriesActionTarget;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::private_document_create_from_shielded_pool) trait PrivateDocumentCreateFromShieldedPoolStateTransitionTransformIntoActionValidationV1
{
    fn transform_into_action_v1(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl PrivateDocumentCreateFromShieldedPoolStateTransitionTransformIntoActionValidationV1
    for PrivateDocumentCreateFromShieldedPoolTransition
{
    /// Generation 0's pool checks and its checks of each target (`checked_pool_balance`,
    /// `checked_target`), with one more as the last check of each target: its private type
    /// must take new entries (`refusal_of_a_closed_type`). Such a type stays in its contract
    /// so that the entries its stores hold can still be read, and an append to it is refused
    /// without a fee, as every refusal of generation 0 is.
    ///
    /// Each target is checked whole before the next, so the first target that is refused gives
    /// the transition's refusal, whichever check refuses it: one target refused refuses the
    /// transition, and nothing of it is appended.
    fn transform_into_action_v1(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let current_total_balance =
            match checked_pool_balance(self, drive, transaction, platform_version)? {
                Ok(current_total_balance) => current_total_balance,
                Err(refusal) => return Ok(refusal),
            };

        let mut targets = Vec::new();
        for target in self.targets() {
            let target =
                match checked_target(drive, &target, &targets, transaction, platform_version)? {
                    Ok(target) => target,
                    Err(refusal) => return Ok(ConsensusValidationResult::new_with_error(refusal)),
                };
            if let Some(refusal) = refusal_of_a_closed_type(&target)? {
                return Ok(ConsensusValidationResult::new_with_error(refusal));
            }
            // Before protocol version 17 no contract is wiped, and nothing is read.
            let not_wiped = validate_contract_not_wiped_for_flat_fee(
                drive,
                target.data_contract.contract.id(),
                transaction,
                platform_version,
            )?;
            if !not_wiped.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(not_wiped.errors));
            }
            targets.push(target);
        }

        Ok(action_appending_to(self, targets, current_total_balance))
    }
}

/// The refusal of a target whose private type takes no new entries, or `None` for one that
/// does. A private type may declare `creationRestrictionMode` from protocol version 16
/// (`parse_private_document` 1), and only as 0 or 2, so anything but "no restrictions" means
/// nobody creates.
///
/// `target` passed `checked_target`, which found its type in its contract: a type missing here
/// is an error of the node and no refusal.
fn refusal_of_a_closed_type(
    target: &PrivateDocumentEntriesActionTarget,
) -> Result<Option<ConsensusError>, Error> {
    let contract = &target.data_contract.contract;
    let document_type = contract
        .document_type_for_name(&target.document_type_name)
        .map_err(|_| {
            Error::Execution(ExecutionError::CorruptedCodeExecution(
                "the private document type of a checked target is not in its contract",
            ))
        })?;
    let creation_restriction_mode = document_type.creation_restriction_mode();
    if creation_restriction_mode == CreationRestrictionMode::NoRestrictions {
        return Ok(None);
    }
    Ok(Some(
        DocumentCreationNotAllowedError::new(
            contract.id(),
            target.document_type_name.clone(),
            creation_restriction_mode,
        )
        .into(),
    ))
}
