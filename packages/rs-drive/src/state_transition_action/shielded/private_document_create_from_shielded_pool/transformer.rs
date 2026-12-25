use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::v0::{
    PrivateDocumentCreateFromShieldedPoolTransitionActionV0, PrivateDocumentEntriesActionTarget,
};
use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPoolTransitionAction;
use dpp::fee::Credits;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;

impl PrivateDocumentCreateFromShieldedPoolTransitionAction {
    /// Transforms the state transition into an action, once the transformer has checked the
    /// pool and, for each target, its type and the entries' size against state
    pub fn try_from_transition(
        value: &PrivateDocumentCreateFromShieldedPoolTransition,
        targets: Vec<PrivateDocumentEntriesActionTarget>,
        current_total_balance: Credits,
        fee_amount: Credits,
    ) -> ConsensusValidationResult<Self> {
        // Both versions build the same action: version 0 gives one target, at bucket 0
        PrivateDocumentCreateFromShieldedPoolTransitionActionV0::try_from_transition(
            value,
            targets,
            current_total_balance,
            fee_amount,
        )
        .map(|action| action.into())
    }
}
