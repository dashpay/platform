use dpp::data_contract::DataContract;
use std::borrow::Cow;
use std::collections::BTreeSet;

use crate::drive::Drive;
use crate::fees::op::LowLevelDriveOperation;

use crate::drive::document::index_uniqueness::internal::validate_uniqueness_of_data::{
    UniquenessOfDataRequestUpdateType, UniquenessOfDataRequestV1,
};
use crate::error::Error;

use dpp::data_contract::document_type::DocumentTypeRef;

use dpp::identifier::Identifier;

use dpp::validation::SimpleConsensusValidationResult;

use dpp::document::DocumentV0Getters;
use grovedb::TransactionArg;

use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use crate::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::{DocumentUpdatePriceTransitionAction, DocumentUpdatePriceTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;

impl Drive {
    /// Validate that a document update_price transition action would be unique in the state
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn validate_document_update_price_transition_action_uniqueness_v1(
        &self,
        contract: &DataContract,
        document_type: DocumentTypeRef,
        document_update_price_transition: &DocumentUpdatePriceTransitionAction,
        owner_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let request = UniquenessOfDataRequestV1 {
            contract,
            document_type,
            owner_id,
            creator_id: document_update_price_transition.document().creator_id(),
            document_id: document_update_price_transition.base().id(),
            created_at: document_update_price_transition.document().created_at(),
            updated_at: document_update_price_transition.document().updated_at(),
            transferred_at: document_update_price_transition.document().transferred_at(),
            created_at_block_height: document_update_price_transition
                .document()
                .created_at_block_height(),
            updated_at_block_height: document_update_price_transition
                .document()
                .updated_at_block_height(),
            transferred_at_block_height: document_update_price_transition
                .document()
                .transferred_at_block_height(),
            created_at_core_block_height: document_update_price_transition
                .document()
                .created_at_core_block_height(),
            updated_at_core_block_height: document_update_price_transition
                .document()
                .updated_at_core_block_height(),
            transferred_at_core_block_height: document_update_price_transition
                .document()
                .transferred_at_core_block_height(),
            data: document_update_price_transition.document().properties(),
            update_type: UniquenessOfDataRequestUpdateType::ChangedDocument {
                changed_owner_id: false,
                changed_updated_at: true,
                changed_transferred_at: false,
                changed_updated_at_block_height: true,
                changed_transferred_at_block_height: false,
                changed_updated_at_core_block_height: true,
                changed_transferred_at_core_block_height: false,
                changed_data_values: Cow::Owned(BTreeSet::from(["price".to_string()])),
            },
        };
        self.validate_uniqueness_of_data_add_to_operations(
            request.into(),
            transaction,
            drive_operations,
            platform_version,
        )
    }
}
