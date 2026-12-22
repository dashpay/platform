use crate::error::Error;
use crate::execution::validation::state_transition::private_document_create_from_shielded_pool::transform_into_action::v0::transform_checking_each_target;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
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
    /// Generation 0's checks, with one more as the last check of each target: its private type
    /// must take new entries (`transform_checking_each_target`). A private type may declare
    /// `creationRestrictionMode` from protocol version 16 (`parse_private_document` 1), and
    /// only as 0 or 2, so anything but "no restrictions" means nobody creates. Such a type
    /// stays in its contract so that the entries its stores hold can still be read, and an
    /// append to it is refused without a fee, as every refusal of generation 0 is.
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
        transform_checking_each_target(self, true, drive, transaction, platform_version)
    }
}
