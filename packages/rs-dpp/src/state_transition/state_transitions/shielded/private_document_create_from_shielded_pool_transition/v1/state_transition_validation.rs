use crate::state_transition::private_document_create_from_shielded_pool_transition::v0::validate_private_document_create_structure;
use crate::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
use crate::state_transition::StateTransitionStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;

impl StateTransitionStructureValidation for PrivateDocumentCreateFromShieldedPoolTransitionV1 {
    /// The checks version 0 makes (`validate_private_document_create_structure`). Whether the
    /// bucket is one the type has needs the contract, so the transform checks it.
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        validate_private_document_create_structure(
            &self.entries,
            &self.actions,
            self.value_balance,
            &self.proof,
            &self.anchor,
            platform_version,
        )
    }
}
