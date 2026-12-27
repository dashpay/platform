use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::v0::{
    PrivateDocumentCreateFromShieldedPoolTransitionActionV0, PrivateDocumentEntriesActionTarget,
};
use crate::state_transition_action::shielded::ShieldedActionNote;
use dpp::fee::Credits;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;

impl PrivateDocumentCreateFromShieldedPoolTransitionActionV0 {
    /// Builds the v0 action from the transition, of either version, the targets the transform
    /// checked against state, in the transition's order, the pool total, and the fee
    pub fn try_from_transition(
        value: &PrivateDocumentCreateFromShieldedPoolTransition,
        targets: Vec<PrivateDocumentEntriesActionTarget>,
        current_total_balance: Credits,
        fee_amount: Credits,
    ) -> ConsensusValidationResult<Self> {
        let notes: Vec<ShieldedActionNote> = value
            .actions()
            .iter()
            .map(ShieldedActionNote::from)
            .collect();

        ConsensusValidationResult::new_with_data(
            PrivateDocumentCreateFromShieldedPoolTransitionActionV0 {
                targets,
                notes,
                anchor: value.anchor(),
                fee_amount,
                current_total_balance,
            },
        )
    }
}
