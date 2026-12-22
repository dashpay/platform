use crate::error::Error;
use crate::execution::validation::state_transition::private_document_create_from_shielded_pool::transform_into_action::v0::PrivateDocumentCreateFromShieldedPoolStateTransitionTransformIntoActionValidationV0;
use dpp::consensus::basic::document::DocumentCreationNotAllowedError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::shielded::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPoolTransitionAction;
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
    /// Version 0, then one more check on each target of the action it built, in the
    /// transition's order: the private type must take new entries. A private type may declare
    /// `creationRestrictionMode` from protocol version 16 (`parse_private_document` 1), and
    /// only as 0 or 2, so anything but "no restrictions" means nobody creates. Such a type
    /// stays in its contract so that the entries its stores hold can still be read, and an
    /// append to it is refused without a fee, as every refusal of version 0 is. One target
    /// refused refuses the transition: nothing of it is appended.
    fn transform_into_action_v1(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let result = self.transform_into_action_v0(drive, transaction, platform_version)?;
        let Some(StateTransitionAction::PrivateDocumentCreateFromShieldedPoolAction(
            PrivateDocumentCreateFromShieldedPoolTransitionAction::V0(action),
        )) = result.data.as_ref()
        else {
            return Ok(result);
        };
        for target in &action.targets {
            let creation_restriction_mode = target
                .data_contract
                .contract
                .document_type_for_name(&target.document_type_name)
                .map(|document_type| document_type.creation_restriction_mode())
                .unwrap_or(CreationRestrictionMode::NoRestrictions);
            if creation_restriction_mode != CreationRestrictionMode::NoRestrictions {
                return Ok(ConsensusValidationResult::new_with_error(
                    DocumentCreationNotAllowedError::new(
                        target.data_contract.contract.id(),
                        target.document_type_name.clone(),
                        creation_restriction_mode,
                    )
                    .into(),
                ));
            }
        }
        Ok(result)
    }
}
