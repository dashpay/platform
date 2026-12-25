use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::batch::DriveHighLevelBatchOperationConverter;
use crate::state_transition_action::action_convert_to_operations::in_the_owners_name::signed_in_the_owners_name;
use crate::util::batch::DriveOperation::{DocumentOperation, IdentityOperation};
use crate::util::batch::{DocumentOperationType, DriveOperation, IdentityOperationType};
use crate::util::object_size_info::DocumentInfo::DocumentOwnedInfo;
use crate::util::object_size_info::{DataContractInfo, DocumentTypeInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use dpp::block::epoch::Epoch;

use dpp::prelude::Identifier;
use std::borrow::Cow;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::document::document_event::DocumentEvent;
use dpp::document::property_names::PRICE;
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::document::DocumentV0Getters;
use dpp::fee::Credits;
use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use crate::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::{DocumentUpdatePriceTransitionAction, DocumentUpdatePriceTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;
use crate::error::drive::DriveError;

impl DriveHighLevelBatchOperationConverter for DocumentUpdatePriceTransitionAction {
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
            .document_update_price_transition
        {
            0 => {
                let data_contract_id = self.base().data_contract_id();
                let document_type_name = self.base().document_type_name().clone();
                let identity_contract_nonce = self.base().identity_contract_nonce();
                let fetch_info = self.base().data_contract_fetch_info();
                let document_update_price_token_cost_operations =
                    self.base().token_cost_operations(owner_id);

                let document = self.document_owned();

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
                        contract_info: DataContractInfo::DataContractFetchInfo(fetch_info),
                        document_type_info: DocumentTypeInfo::DocumentTypeName(document_type_name),
                    }),
                ];

                ops.extend(document_update_price_token_cost_operations);

                Ok(ops)
            }
            1 => {
                // PROTOCOL_VERSION_13: identical to v0 except a price update
                // on a document type that subscribed to pricing history is
                // recorded in the document history system contract.
                let data_contract_id = self.base().data_contract_id();
                let document_type_name = self.base().document_type_name().clone();
                let identity_contract_nonce = self.base().identity_contract_nonce();
                let fetch_info = self.base().data_contract_fetch_info();
                let document_update_price_token_cost_operations =
                    self.base().token_cost_operations(owner_id);

                let document = self.document_owned();

                // The history document is owned and paid for by the seller
                let document_history_operation = if fetch_info
                    .contract
                    .document_type_for_name(document_type_name.as_str())
                    .map(|document_type| document_type.documents_keep_pricing_history())
                    .unwrap_or(false)
                {
                    // The transformer stamped the new asking price onto the
                    // document's $price field; a price update without a price
                    // must never be recorded as a free listing
                    let price: Credits = document
                        .properties()
                        .get_integer(PRICE)
                        .map_err(Error::Value)?;

                    Some(DocumentOperation(DocumentOperationType::DocumentHistory {
                        source_data_contract_id: data_contract_id,
                        source_document_type_name: document_type_name.clone(),
                        source_document_id: document.id(),
                        owner_id,
                        nonce: identity_contract_nonce,
                        event: DocumentEvent::PriceUpdate { price },
                    }))
                } else {
                    None
                };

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
                        contract_info: DataContractInfo::DataContractFetchInfo(fetch_info),
                        document_type_info: DocumentTypeInfo::DocumentTypeName(document_type_name),
                    }),
                ];

                if let Some(document_history_operation) = document_history_operation {
                    ops.push(document_history_operation);
                }

                ops.extend(document_update_price_token_cost_operations);

                Ok(ops)
            }
            2 => {
                // Protocol version 16: generation 1 written in the document owner's name, which
                // document permissions let another identity reprice. The owner keys the
                // document's `$ownerId` index paths, and the signer, `owner_id`, pays: its nonce
                // is bumped, any token cost is its own, and it owns and pays for a pricing
                // history record. A price update by the owner writes what generation 1 writes,
                // which hands the owner the storage a gas sponsor may hold; one by another
                // identity leaves the storage with whoever holds it.
                let data_contract_id = self.base().data_contract_id();
                let document_type_name = self.base().document_type_name().clone();
                let identity_contract_nonce = self.base().identity_contract_nonce();
                let fetch_info = self.base().data_contract_fetch_info();
                let storage_holder_id = self.storage_holder_id();
                let document_update_price_token_cost_operations =
                    self.base().token_cost_operations(owner_id);

                let document = self.document_owned();

                let document_history_operation = if fetch_info
                    .contract
                    .document_type_for_name(document_type_name.as_str())
                    .map(|document_type| document_type.documents_keep_pricing_history())
                    .unwrap_or(false)
                {
                    // The transformer stamped the new asking price onto the
                    // document's $price field; a price update without a price
                    // must never be recorded as a free listing
                    let price: Credits = document
                        .properties()
                        .get_integer(PRICE)
                        .map_err(Error::Value)?;

                    Some(DocumentOperation(DocumentOperationType::DocumentHistory {
                        source_data_contract_id: data_contract_id,
                        source_document_type_name: document_type_name.clone(),
                        source_document_id: document.id(),
                        owner_id,
                        nonce: identity_contract_nonce,
                        event: DocumentEvent::PriceUpdate { price },
                    }))
                } else {
                    None
                };

                let mut ops = vec![
                    IdentityOperation(IdentityOperationType::UpdateIdentityContractNonce {
                        identity_id: owner_id.into_buffer(),
                        contract_id: data_contract_id.into_buffer(),
                        nonce: identity_contract_nonce,
                    }),
                    DocumentOperation(DocumentOperationType::UpdateDocument {
                        owned_document_info: signed_in_the_owners_name(
                            document,
                            owner_id,
                            storage_holder_id,
                            epoch,
                        ),
                        contract_info: DataContractInfo::DataContractFetchInfo(fetch_info),
                        document_type_info: DocumentTypeInfo::DocumentTypeName(document_type_name),
                    }),
                ];

                if let Some(document_history_operation) = document_history_operation {
                    ops.push(document_history_operation);
                }

                ops.extend(document_update_price_token_cost_operations);

                Ok(ops)
            }
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method:
                    "DocumentUpdatePriceTransitionAction::into_high_level_document_drive_operations"
                        .to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}
