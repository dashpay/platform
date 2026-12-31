use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::advanced_structure_v0::DocumentReplaceTransitionActionStructureValidationV0;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::{
    DocumentReplaceTransitionAction, DocumentReplaceTransitionActionAccessorsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentReplaceTransitionActionStructureValidationV1
{
    fn validate_structure_v1(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentReplaceTransitionActionStructureValidationV1 for DocumentReplaceTransitionAction {
    /// Protocol version 16: generation 0, the document's owner being the stored owner the
    /// replace is written in the name of, and `owner_id` the signer, who may be another identity
    /// on a document type with `permissions`.
    fn validate_structure_v1(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let contract_fetch_info = self.base().data_contract_fetch_info();
        let has_permissions = contract_fetch_info
            .contract
            .document_types()
            .get(self.base().document_type_name())
            .is_some_and(|document_type| document_type.permissions().is_some());
        // The transformer names the stored owner on every replace; on a type without
        // permissions it is the signer, which the owner check made sure of
        let stored_owner_id = match self.stored_owner_id() {
            Some(stored_owner_id) => stored_owner_id,
            None if !has_permissions => owner_id,
            None => {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "a replace on a type with permissions names its stored owner, which the \
                     transformer of protocol version 16 sets",
                )))
            }
        };
        self.validate_structure_v0(owner_id, stored_owner_id, platform_version)
    }
}
