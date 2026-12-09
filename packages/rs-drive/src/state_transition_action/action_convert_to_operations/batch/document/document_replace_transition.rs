use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::batch::DriveHighLevelBatchOperationConverter;
use crate::state_transition_action::action_convert_to_operations::in_the_owners_name::written_in_the_owners_name;
use crate::util::batch::DriveOperation::{DocumentOperation, IdentityOperation};
use crate::util::batch::{DocumentOperationType, DriveOperation, IdentityOperationType};
use crate::util::object_size_info::DocumentInfo::DocumentOwnedInfo;
use crate::util::object_size_info::{DataContractInfo, DocumentTypeInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use dpp::block::epoch::Epoch;

use dpp::document::Document;
use dpp::prelude::Identifier;
use std::borrow::Cow;
use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use crate::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::{DocumentFromReplaceTransitionAction, DocumentReplaceTransitionAction, DocumentReplaceTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;
use crate::error::drive::DriveError;

impl DriveHighLevelBatchOperationConverter for DocumentReplaceTransitionAction {
    fn into_high_level_batch_drive_operations<'b>(
        self,
        epoch: &Epoch,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DriveOperation<'b>>, Error> {
        match platform_version
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .document_replace_transition
        {
            0 => {
                let data_contract_id = self.base().data_contract_id();
                let document_type_name = self.base().document_type_name().clone();
                let identity_contract_nonce = self.base().identity_contract_nonce();
                let contract_fetch_info = self.base().data_contract_fetch_info();

                let document_replacement_token_cost_operations =
                    self.base().token_cost_operations(owner_id);
                let document = Document::try_from_owned_replace_transition_action(
                    self,
                    owner_id,
                    platform_version,
                )?;

                let storage_flags =
                    StorageFlags::new_single_epoch(epoch.index, Some(owner_id.to_buffer()));

                let mut ops = vec![
                    IdentityOperation(IdentityOperationType::UpdateIdentityContractNonce {
                        identity_id: owner_id.into_buffer(),
                        contract_id: data_contract_id.into_buffer(),
                        nonce: identity_contract_nonce,
                    }),
                    DocumentOperation(DocumentOperationType::UpdateDocument {
                        owned_document_info: OwnedDocumentInfo {
                            document_info: DocumentOwnedInfo((
                                document,
                                Some(Cow::Owned(storage_flags)),
                            )),
                            owner_id: Some(owner_id.into_buffer()),
                        },
                        contract_info: DataContractInfo::DataContractFetchInfo(contract_fetch_info),
                        document_type_info: DocumentTypeInfo::DocumentTypeName(document_type_name),
                    }),
                ];

                ops.extend(document_replacement_token_cost_operations);

                Ok(ops)
            }
            1 => {
                // Protocol version 16: written in the name of the stored document's owner,
                // which document permissions let another identity replace. The owner keeps the
                // document and keys its `$ownerId` index paths, its storage stays with whoever
                // holds it, and the signer, `owner_id`, pays: its nonce is bumped and any token
                // cost is its own. A replace by the owner of a document whose storage it holds
                // writes what generation 0 writes; on a type with permissions the storage stays
                // with whoever holds it, where generation 0 handed it to the owner.
                let data_contract_id = self.base().data_contract_id();
                let document_type_name = self.base().document_type_name().clone();
                let identity_contract_nonce = self.base().identity_contract_nonce();
                let contract_fetch_info = self.base().data_contract_fetch_info();
                // Every replace protocol version 16 judges names the stored owner; one naming
                // none was built by no validation, and is written in nobody's name
                let document_owner_id = self.stored_owner_id().ok_or(Error::Drive(
                    DriveError::CorruptedCodeExecution(
                        "a replace of protocol version 16 names the stored document's owner",
                    ),
                ))?;
                let storage_holder_id = self.storage_holder_id();

                let document_replacement_token_cost_operations =
                    self.base().token_cost_operations(owner_id);
                let document = Document::try_from_owned_replace_transition_action(
                    self,
                    document_owner_id,
                    platform_version,
                )?;

                let mut ops = vec![
                    IdentityOperation(IdentityOperationType::UpdateIdentityContractNonce {
                        identity_id: owner_id.into_buffer(),
                        contract_id: data_contract_id.into_buffer(),
                        nonce: identity_contract_nonce,
                    }),
                    DocumentOperation(DocumentOperationType::UpdateDocument {
                        owned_document_info: written_in_the_owners_name(
                            document,
                            storage_holder_id,
                            epoch,
                        ),
                        contract_info: DataContractInfo::DataContractFetchInfo(contract_fetch_info),
                        document_type_info: DocumentTypeInfo::DocumentTypeName(document_type_name),
                    }),
                ];

                ops.extend(document_replacement_token_cost_operations);

                Ok(ops)
            }
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method:
                    "DocumentReplaceTransitionAction::into_high_level_document_drive_operations"
                        .to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
