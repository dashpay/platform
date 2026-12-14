#[cfg(feature = "state-transition-signing")]
use crate::shielded::SerializedAction;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
#[cfg(feature = "state-transition-signing")]
use crate::{state_transition::StateTransition, ProtocolError};
#[cfg(feature = "state-transition-signing")]
use platform_value::{BinaryData, Identifier};

impl PrivateDocumentCreateFromShieldedPoolTransitionV1 {
    /// The transition appending `entries` to bucket `bucket` of the type, from an already
    /// proven and signed Orchard spend bundle whose binding signature commits to the bucket
    /// (`private_document_create_in_bucket_extra_sighash_data`).
    #[cfg(feature = "state-transition-signing")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_from_bundle(
        data_contract_id: Identifier,
        document_type_name: String,
        bucket: u16,
        entries: Vec<BinaryData>,
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
    ) -> Result<StateTransition, ProtocolError> {
        let transition = PrivateDocumentCreateFromShieldedPoolTransitionV1 {
            data_contract_id,
            document_type_name,
            bucket,
            entries,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
        };
        Ok(transition.into())
    }
}
