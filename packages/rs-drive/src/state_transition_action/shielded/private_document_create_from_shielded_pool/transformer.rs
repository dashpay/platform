use crate::drive::contract::DataContractFetchInfo;
use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::v0::PrivateDocumentCreateFromShieldedPoolTransitionActionV0;
use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPoolTransitionAction;
use dpp::fee::Credits;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use std::sync::Arc;

impl PrivateDocumentCreateFromShieldedPoolTransitionAction {
    /// Transforms the state transition into an action, once the transformer has checked the
    /// pool, the target type and the entries' size against state
    pub fn try_from_transition(
        value: &PrivateDocumentCreateFromShieldedPoolTransition,
        data_contract: Arc<DataContractFetchInfo>,
        store_chunk_power: u8,
        current_total_balance: Credits,
        fee_amount: Credits,
    ) -> ConsensusValidationResult<Self> {
        // Both versions build the same action: version 0 appends to bucket 0
        PrivateDocumentCreateFromShieldedPoolTransitionActionV0::try_from_transition(
            value,
            data_contract,
            store_chunk_power,
            current_total_balance,
            fee_amount,
        )
        .map(|action| action.into())
    }
}
