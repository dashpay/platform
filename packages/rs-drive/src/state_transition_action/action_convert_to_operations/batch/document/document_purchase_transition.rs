use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::batch::DriveHighLevelBatchOperationConverter;
use crate::util::batch::drive_op_batch::SmartContractOperationType;
use crate::util::batch::DriveOperation::{
    DocumentOperation, IdentityOperation, SmartContractOperation,
};
use crate::util::batch::{DocumentOperationType, DriveOperation, IdentityOperationType};
use crate::util::object_size_info::DocumentInfo::DocumentOwnedInfo;
use crate::util::object_size_info::{DataContractInfo, DocumentTypeInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use dpp::block::epoch::Epoch;
use dpp::dashvm_abi::MAIN_BUCKET;

use dpp::prelude::Identifier;
use std::borrow::Cow;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::document::document_event::DocumentEvent;
use dpp::document::DocumentV0Getters;
use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use crate::state_transition_action::batch::batched_transition::document_transition::document_purchase_transition_action::{DocumentPurchaseTransitionAction, DocumentPurchaseTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;
use crate::error::drive::DriveError;

impl DriveHighLevelBatchOperationConverter for DocumentPurchaseTransitionAction {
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
            .document_purchase_transition
        {
            0 => {
                let data_contract_id = self.base().data_contract_id();
                let document_type_name = self.base().document_type_name().clone();
                let identity_contract_nonce = self.base().identity_contract_nonce();
                let original_owner_id = self.original_owner_id();
                let purchase_amount = self.price();
                let contract_fetch_info = self.base().data_contract_fetch_info();

                let document_purchase_token_cost_operations =
                    self.base().token_cost_operations(owner_id);

                let document = self.document_owned();

                // we are purchasing the document so the new storage flags should be on the new owner

                let new_document_owner_id = owner_id;

                let storage_flags = StorageFlags::new_single_epoch(
                    epoch.index,
                    Some(new_document_owner_id.to_buffer()),
                );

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
                            owner_id: Some(new_document_owner_id.into_buffer()),
                        },
                        contract_info: DataContractInfo::DataContractFetchInfo(contract_fetch_info),
                        document_type_info: DocumentTypeInfo::DocumentTypeName(document_type_name),
                    }),
                    IdentityOperation(IdentityOperationType::RemoveFromIdentityBalance {
                        identity_id: owner_id.to_buffer(),
                        balance_to_remove: purchase_amount,
                    }),
                    IdentityOperation(IdentityOperationType::AddToIdentityBalance {
                        identity_id: original_owner_id.to_buffer(),
                        added_balance: purchase_amount,
                    }),
                ];

                ops.extend(document_purchase_token_cost_operations);

                Ok(ops)
            }
            version @ (1 | 2) => {
                // PROTOCOL_VERSION_13: identical to v0 except a purchased
                // DPNS domain document has its `records.identity` rewritten to
                // the buyer so the username resolves to its new owner.
                // PROTOCOL_VERSION_17: 2 is identical to 1 except that a contract, which
                // has no identity balance, is paid for its document into its main bucket.
                let data_contract_id = self.base().data_contract_id();
                let document_type_name = self.base().document_type_name().clone();
                let identity_contract_nonce = self.base().identity_contract_nonce();
                let original_owner_id = self.original_owner_id();
                let purchase_amount = self.price();
                let contract_fetch_info = self.base().data_contract_fetch_info();

                let document_purchase_token_cost_operations =
                    self.base().token_cost_operations(owner_id);

                let mut document = self.document_owned();

                // we are purchasing the document so the new storage flags should be on the new owner

                let new_document_owner_id = owner_id;

                // If the document type subscribed to purchase history, record
                // this sale in the document history system contract. The
                // history document is owned and paid for by the buyer.
                let document_history_operation = contract_fetch_info
                    .contract
                    .document_type_for_name(document_type_name.as_str())
                    .ok()
                    .filter(|document_type| document_type.documents_keep_purchase_history())
                    .map(|_| {
                        DocumentOperation(DocumentOperationType::DocumentHistory {
                            source_data_contract_id: data_contract_id,
                            source_document_type_name: document_type_name.clone(),
                            source_document_id: document.id(),
                            owner_id,
                            nonce: identity_contract_nonce,
                            event: DocumentEvent::Purchase {
                                seller_id: original_owner_id,
                                price: purchase_amount,
                            },
                        })
                    });

                super::rewrite_dpns_domain_identity_record_to_new_owner(
                    &mut document,
                    data_contract_id,
                    document_type_name.as_str(),
                    new_document_owner_id,
                )?;

                let storage_flags = StorageFlags::new_single_epoch(
                    epoch.index,
                    Some(new_document_owner_id.to_buffer()),
                );

                let pay_seller = if version >= 2 && original_owner_id == data_contract_id {
                    SmartContractOperation(SmartContractOperationType::AddCredits {
                        contract_id: data_contract_id,
                        bucket: MAIN_BUCKET.to_string(),
                        amount: purchase_amount,
                    })
                } else {
                    IdentityOperation(IdentityOperationType::AddToIdentityBalance {
                        identity_id: original_owner_id.to_buffer(),
                        added_balance: purchase_amount,
                    })
                };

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
                            owner_id: Some(new_document_owner_id.into_buffer()),
                        },
                        contract_info: DataContractInfo::DataContractFetchInfo(contract_fetch_info),
                        document_type_info: DocumentTypeInfo::DocumentTypeName(document_type_name),
                    }),
                    IdentityOperation(IdentityOperationType::RemoveFromIdentityBalance {
                        identity_id: owner_id.to_buffer(),
                        balance_to_remove: purchase_amount,
                    }),
                    pay_seller,
                ];

                if let Some(document_history_operation) = document_history_operation {
                    ops.push(document_history_operation);
                }

                ops.extend(document_purchase_token_cost_operations);

                Ok(ops)
            }
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method:
                    "DocumentPurchaseTransitionAction::into_high_level_document_drive_operations"
                        .to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}
