use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::InvalidDocumentTypeError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use drive::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::{DocumentUpdatePriceTransitionAction, DocumentUpdatePriceTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use crate::error::Error;
use crate::execution::validation::state_transition::state_transitions::batch::action_validation::document::uniqueness::validate_uniqueness_with_fee;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_base_transaction_action::DocumentBaseTransitionActionValidation;
use crate::platform_types::platform::PlatformStateRef;

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentUpdatePriceTransitionActionStateValidationV0 {
    /// Validates the price update `signer_id` signs of a document `owner_id` owns: the signer's
    /// nonce and token payment, and the type's unique indexes, where `$ownerId` reads the
    /// owner. Every protocol version that selects this generation alone has the transformer
    /// hold the signer to the owner, so its dispatcher passes the signer as both.
    #[allow(clippy::too_many_arguments)]
    fn validate_state_v0(
        &self,
        platform: &PlatformStateRef,
        signer_id: Identifier,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}
impl DocumentUpdatePriceTransitionActionStateValidationV0 for DocumentUpdatePriceTransitionAction {
    fn validate_state_v0(
        &self,
        platform: &PlatformStateRef,
        signer_id: Identifier,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let validation_result = self.base().validate_state(
            platform,
            signer_id,
            block_info,
            "update price",
            execution_context,
            transaction,
            platform_version,
        )?;
        if !validation_result.is_valid() {
            return Ok(validation_result);
        }
        let contract_fetch_info = self.base().data_contract_fetch_info();

        let contract = &contract_fetch_info.contract;

        let document_type_name = self.base().document_type_name();

        let Some(document_type) = contract.document_type_optional_for_name(document_type_name)
        else {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidDocumentTypeError::new(document_type_name.clone(), contract.id()).into(),
            ));
        };

        // There is no need to verify that the document already existed, since this is done when
        // transforming into an action

        if document_type.indexes().values().any(|index| index.unique) {
            validate_uniqueness_with_fee(
                platform.drive,
                block_info,
                execution_context,
                |operations| {
                    platform
                        .drive
                        .validate_document_update_price_transition_action_uniqueness(
                            contract,
                            document_type,
                            self,
                            owner_id,
                            transaction,
                            operations,
                            platform_version,
                        )
                },
                platform_version,
            )
        } else {
            Ok(SimpleConsensusValidationResult::new())
        }
    }
}
