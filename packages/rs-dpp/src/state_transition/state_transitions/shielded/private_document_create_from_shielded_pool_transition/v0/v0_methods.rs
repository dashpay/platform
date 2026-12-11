#[cfg(feature = "state-transition-signing")]
use crate::shielded::SerializedAction;
use crate::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
#[cfg(feature = "state-transition-signing")]
use crate::{state_transition::StateTransition, ProtocolError};
#[cfg(feature = "state-transition-signing")]
use platform_value::{BinaryData, Identifier};
#[cfg(feature = "state-transition-signing")]
use platform_version::version::PlatformVersion;

impl PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0
    for PrivateDocumentCreateFromShieldedPoolTransitionV0
{
    #[cfg(feature = "state-transition-signing")]
    fn try_from_bundle(
        data_contract_id: Identifier,
        document_type_name: String,
        entries: Vec<BinaryData>,
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
        _platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        let transition = PrivateDocumentCreateFromShieldedPoolTransitionV0 {
            data_contract_id,
            document_type_name,
            entries,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
        };
        Ok(transition.into())
    }

    /// Version 0 names no bucket: it appends to bucket 0, and any other is refused.
    #[cfg(feature = "state-transition-signing")]
    fn try_from_bundle_in_bucket(
        data_contract_id: Identifier,
        document_type_name: String,
        bucket: u16,
        entries: Vec<BinaryData>,
        actions: Vec<SerializedAction>,
        value_balance: u64,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        if bucket != 0 {
            return Err(ProtocolError::Generic(format!(
                "a private document create of version 0 appends to bucket 0, not bucket {bucket}"
            )));
        }
        Self::try_from_bundle(
            data_contract_id,
            document_type_name,
            entries,
            actions,
            value_balance,
            anchor,
            proof,
            binding_signature,
            platform_version,
        )
    }
}
