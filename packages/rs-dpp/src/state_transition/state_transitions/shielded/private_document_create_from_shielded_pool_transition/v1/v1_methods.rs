#[cfg(feature = "state-transition-signing")]
use crate::shielded::SerializedAction;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;
#[cfg(feature = "state-transition-signing")]
use crate::{state_transition::StateTransition, ProtocolError};

impl PrivateDocumentCreateFromShieldedPoolTransitionV1 {
    /// The transition appending to `targets`, from an already proven and signed Orchard spend
    /// bundle whose binding signature commits to every one of them
    /// (`private_document_create_targets_extra_sighash_data`).
    #[cfg(feature = "state-transition-signing")]
    pub(crate) fn try_from_bundle(
        targets: Vec<PrivateDocumentEntriesTarget>,
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
    ) -> Result<StateTransition, ProtocolError> {
        let transition = PrivateDocumentCreateFromShieldedPoolTransitionV1 {
            targets,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
        };
        Ok(transition.into())
    }
}
