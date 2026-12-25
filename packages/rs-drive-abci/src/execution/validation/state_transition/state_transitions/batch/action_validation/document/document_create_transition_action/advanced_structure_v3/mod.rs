use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::advanced_structure_v2::DocumentCreateTransitionActionStructureValidationV2;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::refusal_before_reads;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::document::document_action_not_permitted_error::DocumentActionNotPermittedError;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::permissions::{
    DocumentAction, DocumentTypePermissionsGetters,
};
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::{
    DocumentCreateTransitionAction, DocumentCreateTransitionActionAccessorsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentCreateTransitionActionStructureValidationV3
{
    fn validate_structure_v3(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentCreateTransitionActionStructureValidationV3 for DocumentCreateTransitionAction {
    /// Protocol version 16: generation 2, then, on a document type with `permissions`, the
    /// read-free part of its create rules. A create no rule could permit, whatever every role
    /// and `when` said, is refused here, before its state is read, with
    /// `DocumentActionNotPermittedError`; a type with permissions declares no
    /// `creationRestrictionMode`, which generation 2 then judges as anyone may create.
    fn validate_structure_v3(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let result = self.validate_structure_v2(owner_id, block_info, network, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }
        let contract_fetch_info = self.base().data_contract_fetch_info();
        let contract = &contract_fetch_info.contract;
        let document_type_name = self.base().document_type_name();
        let Some(permissions) = contract
            .document_types()
            .get(document_type_name)
            .and_then(|document_type| document_type.permissions())
        else {
            return Ok(result);
        };
        let change_set =
            self.change_set()
                .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "a create of a type with permissions carries its change set, which the \
                 transformer of protocol version 16 sets",
                )))?;
        // The writer creates the document and owns it
        let refusal = refusal_before_reads(
            permissions,
            contract,
            document_type_name,
            DocumentAction::Create,
            owner_id,
            owner_id,
            None,
            Some(change_set),
            true,
            platform_version,
        )?;
        Ok(match refusal {
            Some(reason) => SimpleConsensusValidationResult::new_with_error(
                DocumentActionNotPermittedError::new(
                    self.base().id(),
                    document_type_name.clone(),
                    DocumentAction::Create.wire_name().to_string(),
                    owner_id,
                    reason,
                )
                .into(),
            ),
            None => result,
        })
    }
}
