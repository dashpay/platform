use crate::util::estimated_layers::EstimatedLayers;
use crate::drive::document::time_range_ttl::WrittenDocument;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::state_transition_action::batch::storage_sponsor_of_document_type;
use crate::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::ConsumedDocument;
use crate::util::batch::drive_op_batch::DriveLowLevelOperationConverter;
use crate::util::object_size_info::DocumentInfo::{DocumentRefAndSerialization, DocumentRefInfo};
use crate::util::object_size_info::{
    DataContractInfo, DocumentAndContractInfo, DocumentInfoV0Methods, DocumentTypeInfo,
    OwnedDocumentInfo,
};
use crate::util::storage_flags::StorageFlags;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::document_event::DocumentEvent;
use dpp::document::Document;
use dpp::prelude::{Identifier, IdentityNonce};

use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;

use crate::drive::votes::resolved::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePollWithContractInfo;
use dpp::platform_value::Value;
use dpp::version::PlatformVersion;
use dpp::voting::vote_info_storage::contested_document_vote_poll_stored_info::ContestedDocumentVotePollStoredInfo;
use dpp::ProtocolError;
use grovedb::TransactionArg;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// A wrapper for a document operation
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum DocumentOperation<'a> {
    /// An add operation
    AddOperation {
        /// Document info with maybe the owner id
        owned_document_info: OwnedDocumentInfo<'a>,
        /// Should we override the document if one already exists?
        override_document: bool,
    },
    /// An update operation
    UpdateOperation(UpdateOperationInfo<'a>),
}

/// Document and contract info
#[derive(Clone, Debug)]
pub struct DocumentOperationsForContractDocumentType<'a> {
    /// Document info
    pub operations: Vec<DocumentOperation<'a>>,
    ///DataContract
    pub contract: &'a DataContract,
    /// Document type
    pub document_type: DocumentTypeRef<'a>,
}

/// Operations on Documents
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum DocumentOperationType<'a> {
    /// Adds a document to a contract matching the desired info.
    AddDocument {
        /// The document and contract info, also may contain the owner_id
        owned_document_info: OwnedDocumentInfo<'a>,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
        /// Should we override the document if one already exists?
        override_document: bool,
    },
    /// Adds a contested document to a contract matching the desired info.
    /// A contested document is a document that is trying to a acquire a
    /// unique index that has a conflict resolution mechanism
    AddContestedDocument {
        /// The document and contract info, also may contain the owner_id
        owned_document_info: OwnedDocumentInfo<'a>,
        /// The vote poll in question that will should be created
        contested_document_resource_vote_poll: ContestedDocumentResourceVotePollWithContractInfo,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
        /// Should we insert without verifying first that the document doesn't already exist
        insert_without_check: bool,
        /// Should we also insert the vote poll stored info
        also_insert_vote_poll_stored_info: Option<ContestedDocumentVotePollStoredInfo>,
    },
    /// Updates a document and returns the associated fee.
    UpdateDocument {
        /// The document and contract info, also may contain the owner_id
        owned_document_info: OwnedDocumentInfo<'a>,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
    },
    /// Adds a document and deletes the documents its create consumed: the commitments a
    /// `refersTo` lookup found for a reference declaring `consume` (protocol version 14),
    /// each a document of the same contract. One conversion builds the add first and then
    /// each delete against the operations already built, so a tree the new document writes
    /// into (an index bucket shared with a consumed document, an expirations tree of the
    /// same millisecond) is not taken for empty and deleted from under the insert.
    AddDocumentAndDeleteConsumed {
        /// The document and contract info, also may contain the owner_id
        owned_document_info: OwnedDocumentInfo<'a>,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
        /// The consumed documents, by id and document type name
        consumed_documents: Vec<(Identifier, String)>,
    },
    /// `AddDocumentAndDeleteConsumed` for the create conversion 1 (protocol version 15): each
    /// consumed document is deleted from what its lookup read
    /// (`Drive::force_delete_read_document_for_contract_operations`), without reading it again,
    /// and by its id when nothing was kept of the read.
    AddDocumentAndDeleteReadConsumed {
        /// The document and contract info, also may contain the owner_id
        owned_document_info: OwnedDocumentInfo<'a>,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
        /// The consumed documents, with what their lookups read
        consumed_documents: Vec<ConsumedDocument>,
    },
    /// Deletes a document
    DeleteDocument {
        /// The document id
        document_id: Identifier,
        /// The identity credited with the lifecycle record a keep-history
        /// delete writes; `None` credits nobody.
        deleter_id: Option<Identifier>,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
    },
    /// Removes a bounded chunk of the retained revisions of an already deleted
    /// keep-history document, dropping the history subtree and the lifecycle
    /// record with the terminal chunk. Whether the type allows erasure and who
    /// may start one are decided in transition validation, like a delete's
    /// ownership; this operation assumes both.
    EraseDocument {
        /// The document id
        document_id: Identifier,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
    },
    /// Deletes a document without consulting `canBeDeleted`, which rules what the document's
    /// own owner may do. Used for a deletion on behalf of the contract's moderators (the
    /// caller has checked that the document type sets `moderatorAbilities.delete`), for a
    /// document a contested create consumes (the consume rules admitted it, protocol version
    /// 14), and for the platform's deletion of a document whose type declares a `ttl` once it
    /// has passed (protocol version 14), which also removes the document's expirations tree
    /// entry. A document type that keeps history is still refused, as both keywords are on
    /// such a type.
    ForceDeleteDocument {
        /// The document id
        document_id: Identifier,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
    },
    /// The delete of a document a contested create consumes, for the create conversion 1
    /// (protocol version 15): `ForceDeleteDocument`'s, from what the create's lookup read
    /// (`Drive::force_delete_read_document_for_contract_operations`), without reading it again,
    /// and by its id when nothing was kept of the read.
    ForceDeleteReadDocument {
        /// The consumed document, with what its lookup read
        consumed_document: ConsumedDocument,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
    },
    /// Deletes an indexOnly document from its property values — there is
    /// no primary-storage row to fetch, so the values (plus the owner)
    /// are what every index entry is recomputed from. `$createdAt` may
    /// ride in `data` under its system key when the type indexes it.
    DeleteIndexOnlyDocument {
        /// The document id (deterministic; never stored)
        document_id: Identifier,
        /// The owner whose entries are being removed
        owner_id: Identifier,
        /// The document's property values
        data: BTreeMap<String, Value>,
        /// Data Contract info to potentially be resolved if needed
        contract_info: DataContractInfo<'a>,
        /// Document type
        document_type_info: DocumentTypeInfo<'a>,
    },
    /// Convenience method to add a withdrawal document.
    AddWithdrawalDocument {
        /// The document and contract info, also may contain the owner_id
        owned_document_info: OwnedDocumentInfo<'a>,
    },
    /// Adds a document to a contract.
    MultipleDocumentOperationsForSameContractDocumentType {
        /// The document operations
        document_operations: DocumentOperationsForContractDocumentType<'a>,
    },
    /// Adds a historical document to the document history system contract,
    /// recording a transfer, purchase, or price update of a document whose
    /// document type subscribed to history.
    DocumentHistory {
        /// The data contract of the source document
        source_data_contract_id: Identifier,
        /// The document type name of the source document
        source_document_type_name: String,
        /// The source document
        source_document_id: Identifier,
        /// The identity making the event
        owner_id: Identifier,
        /// The nonce
        nonce: IdentityNonce,
        /// The document event
        event: DocumentEvent,
    },
}

/// The delete of a document a create consumes, without its type's `canBeDeleted` guard: from
/// what the create's lookup read when it kept the read, and otherwise by the document's id, as
/// `ForceDeleteDocument` deletes it. `contract` is the create's: registration refuses `consume`
/// beside a `findBy` into another contract (data contract reference validation 0), so the lookup
/// read a document of `contract`, and a read is deleted there without being read again.
#[allow(clippy::too_many_arguments)]
fn force_delete_consumed_document_operations(
    drive: &Drive,
    consumed_document: ConsumedDocument,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    previous_batch_operations: Option<&mut Vec<LowLevelDriveOperation>>,
    estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
    block_info: &BlockInfo,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Vec<LowLevelDriveOperation>, Error> {
    match consumed_document.read {
        Some(document) => drive.force_delete_read_document_for_contract_operations(
            document,
            contract,
            document_type,
            previous_batch_operations,
            estimated_costs_only_with_layer_info,
            block_info.time_ms,
            transaction,
            platform_version,
        ),
        None => drive.force_delete_document_for_contract_operations(
            consumed_document.document_id,
            contract,
            document_type,
            block_info,
            None,
            previous_batch_operations,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        ),
    }
}

/// The document that an operation writes, unless only its size is known.
fn written_document<'a>(info: &'a OwnedDocumentInfo<'_>) -> WrittenDocument<'a> {
    let document = info.document_info.get_borrowed_document();
    document.map_or(WrittenDocument::Unknown, WrittenDocument::Known)
}

impl DriveLowLevelOperationConverter for DocumentOperationType<'_> {
    fn into_low_level_drive_operations(
        self,
        drive: &Drive,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        if estimated_costs_only_with_layer_info.is_none() {
            self.prepare_time_range_ttl(drive, block_info, transaction, platform_version)?;
        }
        self.into_low_level_drive_operations_after_ttl_drain(
            drive,
            estimated_costs_only_with_layer_info,
            None,
            block_info,
            transaction,
            platform_version,
        )
    }
}

impl DocumentOperationType<'_> {
    /// Adds this operation's part to the owner handover of the batch it is in (see
    /// `GroveDbOpBatch::owner_handover`): nothing unless it updates a document, and then the
    /// owner of the update's contract when the document type offers gas sponsorship, the
    /// identity that may hold the storage of a document someone else owns.
    ///
    /// An update naming only its contract's id reads the contract here, at no charge: lowering
    /// the operation fetches it again and bills that. A contract that is not stored has no
    /// sponsor, and the lowering answers for it.
    pub(crate) fn add_to_owner_handover(
        &self,
        owner_handover: &mut Option<BTreeSet<[u8; 32]>>,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let storage_sponsor = match self {
            Self::UpdateDocument {
                contract_info,
                document_type_info,
                ..
            } => {
                let fetched_contract;
                let contract = match contract_info {
                    DataContractInfo::DataContractFetchInfo(fetch_info) => {
                        Some(&fetch_info.contract)
                    }
                    DataContractInfo::BorrowedDataContract(contract) => Some(*contract),
                    DataContractInfo::OwnedDataContract(contract) => Some(contract),
                    DataContractInfo::DataContractId(contract_id) => {
                        // Not cached here, so the lowering's fetch finds the cache as it
                        // would have
                        fetched_contract = drive.get_contract_with_fetch_info(
                            contract_id.to_buffer(),
                            false,
                            transaction,
                            platform_version,
                        )?;
                        fetched_contract
                            .as_ref()
                            .map(|fetch_info| &fetch_info.contract)
                    }
                };
                match contract {
                    Some(contract) => storage_sponsor_of_document_type(
                        contract,
                        document_type_info.clone().resolve(contract)?,
                    ),
                    None => None,
                }
            }
            Self::MultipleDocumentOperationsForSameContractDocumentType {
                document_operations,
            } if document_operations
                .operations
                .iter()
                .any(|operation| matches!(operation, DocumentOperation::UpdateOperation(_))) =>
            {
                storage_sponsor_of_document_type(
                    document_operations.contract,
                    document_operations.document_type,
                )
            }
            _ => return Ok(()),
        };
        owner_handover
            .get_or_insert_with(BTreeSet::new)
            .extend(storage_sponsor);
        Ok(())
    }

    /// Run all direct TTL cleanup before any operation in this batch is built.
    pub(crate) fn prepare_time_range_ttl(
        &self,
        drive: &Drive,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if platform_version
            .system_limits
            .min_time_range_ttl_drop_operations_per_write
            .is_none()
        {
            return Ok(());
        }
        // Each document earns a drainage budget, but all budgets are spent
        // before the first document's low-level ops are queued.
        self.for_each_written_document(
            drive,
            block_info,
            transaction,
            |contract, document_type, _, written| {
                drive.prepare_document_time_range_ttl(
                    contract,
                    document_type,
                    written,
                    block_info.time_ms,
                    transaction,
                    platform_version,
                )
            },
            platform_version,
        )
    }

    /// Calls `visit` with the contract and document type of every document
    /// this operation writes or deletes, once per document, the consumed
    /// documents of an `AddDocumentAndDeleteConsumed` included, and whether
    /// the write may preallocate referring types' trees: a plain insert, the
    /// one write that does (a contested insert never does; an overriding insert
    /// that turns out an update is counted conservatively). Withdrawals and
    /// document history write system types and are not visited. Resolution reads are unbilled
    /// maintenance; normal conversion still resolves and bills the contract
    /// through its usual path.
    pub fn for_each_document_type(
        &self,
        drive: &Drive,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        mut visit: impl FnMut(&DataContract, DocumentTypeRef, bool) -> Result<(), Error>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.for_each_written_document(
            drive,
            block_info,
            transaction,
            |contract, document_type, preallocates, _| visit(contract, document_type, preallocates),
            platform_version,
        )
    }

    /// [`Self::for_each_document_type`], and what is written each time.
    pub(crate) fn for_each_written_document(
        &self,
        drive: &Drive,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        mut visit: impl FnMut(
            &DataContract,
            DocumentTypeRef,
            bool,
            WrittenDocument,
        ) -> Result<(), Error>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match self {
            Self::AddDocument {
                contract_info,
                document_type_info,
                ..
            }
            | Self::AddContestedDocument {
                contract_info,
                document_type_info,
                ..
            }
            | Self::UpdateDocument {
                contract_info,
                document_type_info,
                ..
            }
            | Self::DeleteDocument {
                contract_info,
                document_type_info,
                ..
            }
            | Self::ForceDeleteDocument {
                contract_info,
                document_type_info,
                ..
            }
            | Self::DeleteIndexOnlyDocument {
                contract_info,
                document_type_info,
                ..
            } => {
                let resolved = contract_info.clone().resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut vec![],
                    platform_version,
                )?;
                let contract = resolved.as_ref();
                let written = match self {
                    Self::AddDocument {
                        owned_document_info,
                        ..
                    }
                    | Self::AddContestedDocument {
                        owned_document_info,
                        ..
                    }
                    | Self::UpdateDocument {
                        owned_document_info,
                        ..
                    } => written_document(owned_document_info),
                    _ => WrittenDocument::Nothing,
                };
                visit(
                    contract,
                    document_type_info.clone().resolve(contract)?,
                    matches!(self, Self::AddDocument { .. }),
                    written,
                )
            }
            Self::MultipleDocumentOperationsForSameContractDocumentType {
                document_operations,
            } => {
                for operation in &document_operations.operations {
                    let written = match operation {
                        DocumentOperation::AddOperation {
                            owned_document_info,
                            ..
                        } => written_document(owned_document_info),
                        DocumentOperation::UpdateOperation(update) => {
                            WrittenDocument::Known(update.document)
                        }
                    };
                    visit(
                        document_operations.contract,
                        document_operations.document_type,
                        matches!(operation, DocumentOperation::AddOperation { .. }),
                        written,
                    )?;
                }
                Ok(())
            }
            // The new document's type and every consumed document's type
            Self::AddDocumentAndDeleteConsumed {
                owned_document_info,
                contract_info,
                document_type_info,
                consumed_documents,
                ..
            } => {
                let resolved = contract_info.clone().resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut vec![],
                    platform_version,
                )?;
                let contract = resolved.as_ref();
                visit(
                    contract,
                    document_type_info.clone().resolve(contract)?,
                    true,
                    written_document(owned_document_info),
                )?;
                for (_, document_type_name) in consumed_documents {
                    visit(
                        contract,
                        DocumentTypeInfo::DocumentTypeName(document_type_name.clone())
                            .resolve(contract)?,
                        false,
                        WrittenDocument::Nothing,
                    )?;
                }
                Ok(())
            }
            // The new document's type and every consumed document's type
            Self::AddDocumentAndDeleteReadConsumed {
                owned_document_info,
                contract_info,
                document_type_info,
                consumed_documents,
                ..
            } => {
                let resolved = contract_info.clone().resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut vec![],
                    platform_version,
                )?;
                let contract = resolved.as_ref();
                visit(
                    contract,
                    document_type_info.clone().resolve(contract)?,
                    true,
                    written_document(owned_document_info),
                )?;
                for consumed_document in consumed_documents {
                    visit(
                        contract,
                        DocumentTypeInfo::DocumentTypeName(
                            consumed_document.document_type_name.clone(),
                        )
                        .resolve(contract)?,
                        false,
                        WrittenDocument::Nothing,
                    )?;
                }
                Ok(())
            }
            Self::ForceDeleteReadDocument {
                consumed_document,
                contract_info,
            } => {
                let resolved = contract_info.clone().resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut vec![],
                    platform_version,
                )?;
                let contract = resolved.as_ref();
                visit(
                    contract,
                    DocumentTypeInfo::DocumentTypeName(
                        consumed_document.document_type_name.clone(),
                    )
                    .resolve(contract)?,
                    false,
                    WrittenDocument::Nothing,
                )
            }
            // These write to system contracts.
            Self::AddWithdrawalDocument { .. } | Self::DocumentHistory { .. } => Ok(()),
            // An erase acts on a document whose delete already removed every
            // index reference, so there is nothing left to drain.
            Self::EraseDocument { .. } => Ok(()),
        }
    }

    pub(crate) fn into_low_level_drive_operations_after_ttl_drain(
        self,
        drive: &Drive,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        previous_batch_operations: Option<&mut Vec<LowLevelDriveOperation>>,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match self {
            DocumentOperationType::AddDocument {
                owned_document_info,
                contract_info,
                document_type_info,
                override_document,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                let document_and_contract_info = DocumentAndContractInfo {
                    owned_document_info,
                    contract,
                    document_type,
                };
                let mut operations = drive.add_document_for_contract_operations_without_ttl_drain(
                    document_and_contract_info,
                    override_document,
                    block_info,
                    &mut None,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?;
                drive_operations.append(&mut operations);
                Ok(drive_operations)
            }
            DocumentOperationType::AddContestedDocument {
                owned_document_info,
                contested_document_resource_vote_poll,
                contract_info,
                document_type_info,
                insert_without_check,
                also_insert_vote_poll_stored_info,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                let document_and_contract_info = DocumentAndContractInfo {
                    owned_document_info,
                    contract,
                    document_type,
                };
                let mut operations = drive.add_contested_document_for_contract_operations(
                    document_and_contract_info,
                    contested_document_resource_vote_poll,
                    insert_without_check,
                    block_info,
                    also_insert_vote_poll_stored_info,
                    &mut None,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?;
                drive_operations.append(&mut operations);
                Ok(drive_operations)
            }
            DocumentOperationType::AddWithdrawalDocument {
                owned_document_info,
            } => {
                let contract = drive
                    .cache
                    .system_data_contracts
                    .load_withdrawals(platform_version)?;

                let document_type = contract
                    .document_type_for_name(withdrawal::NAME)
                    .map_err(ProtocolError::DataContractError)?;

                let document_and_contract_info = DocumentAndContractInfo {
                    owned_document_info,
                    contract: &contract,
                    document_type,
                };
                drive.add_document_for_contract_operations_without_ttl_drain(
                    document_and_contract_info,
                    false,
                    block_info,
                    &mut None,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )
            }
            DocumentOperationType::UpdateDocument {
                owned_document_info,
                contract_info,
                document_type_info,
            } => {
                let mut drive_operations = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                let document_and_contract_info = DocumentAndContractInfo {
                    owned_document_info,
                    contract,
                    document_type,
                };
                let mut operations = drive
                    .update_document_for_contract_operations_without_ttl_drain(
                        document_and_contract_info,
                        block_info,
                        &mut None,
                        estimated_costs_only_with_layer_info,
                        transaction,
                        platform_version,
                    )?;
                drive_operations.append(&mut operations);
                Ok(drive_operations)
            }
            DocumentOperationType::DocumentHistory {
                source_data_contract_id,
                source_document_type_name,
                source_document_id,
                owner_id,
                nonce,
                event,
            } => {
                let batch_operations = drive.add_document_history_operations(
                    source_data_contract_id,
                    source_document_type_name.as_str(),
                    source_document_id,
                    owner_id,
                    nonce,
                    event,
                    block_info,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?;
                Ok(batch_operations)
            }
            DocumentOperationType::AddDocumentAndDeleteConsumed {
                owned_document_info,
                contract_info,
                document_type_info,
                consumed_documents,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                let document_and_contract_info = DocumentAndContractInfo {
                    owned_document_info,
                    contract,
                    document_type,
                };
                let mut operations = drive.add_document_for_contract_operations_without_ttl_drain(
                    document_and_contract_info,
                    false,
                    block_info,
                    &mut None,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?;
                drive_operations.append(&mut operations);
                // Each delete sees the add and the earlier deletes as pending: a tree
                // holding a pending insert is not empty. A consumed document is deleted
                // without its owner's `canBeDeleted` guard: the consume rules admitted it,
                // and a type whose documents only a consume deletes
                // (`canBeDeleted: "onlyWhenConsumed"`) refuses its owner's delete
                for (document_id, document_type_name) in consumed_documents {
                    let consumed_document_type =
                        DocumentTypeInfo::DocumentTypeName(document_type_name).resolve(contract)?;
                    let mut operations = drive.force_delete_document_for_contract_operations(
                        document_id,
                        contract,
                        consumed_document_type,
                        block_info,
                        None,
                        Some(&mut drive_operations),
                        estimated_costs_only_with_layer_info,
                        transaction,
                        platform_version,
                    )?;
                    drive_operations.append(&mut operations);
                }
                Ok(drive_operations)
            }
            DocumentOperationType::AddDocumentAndDeleteReadConsumed {
                owned_document_info,
                contract_info,
                document_type_info,
                consumed_documents,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                let document_and_contract_info = DocumentAndContractInfo {
                    owned_document_info,
                    contract,
                    document_type,
                };
                let mut operations = drive.add_document_for_contract_operations_without_ttl_drain(
                    document_and_contract_info,
                    false,
                    block_info,
                    &mut None,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?;
                drive_operations.append(&mut operations);
                // As `AddDocumentAndDeleteConsumed`: each delete sees the add and the earlier
                // deletes as pending, and skips its owner's `canBeDeleted` guard
                for consumed_document in consumed_documents {
                    let consumed_document_type = DocumentTypeInfo::DocumentTypeName(
                        consumed_document.document_type_name.clone(),
                    )
                    .resolve(contract)?;
                    let mut operations = force_delete_consumed_document_operations(
                        drive,
                        consumed_document,
                        contract,
                        consumed_document_type,
                        Some(&mut drive_operations),
                        estimated_costs_only_with_layer_info,
                        block_info,
                        transaction,
                        platform_version,
                    )?;
                    drive_operations.append(&mut operations);
                }
                Ok(drive_operations)
            }
            DocumentOperationType::DeleteDocument {
                document_id,
                deleter_id,
                contract_info,
                document_type_info,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;
                let previous_batch_operations = if document_type.documents_keep_history() {
                    previous_batch_operations
                } else {
                    None
                };

                let mut operations = drive
                    .delete_document_for_contract_operations_without_ttl_drain(
                        document_id,
                        contract,
                        document_type,
                        block_info,
                        deleter_id,
                        previous_batch_operations,
                        estimated_costs_only_with_layer_info,
                        transaction,
                        platform_version,
                    )?;
                // Protocols through 14 return only the delete's operations.
                // Generation 1 deletes retain the contract fetch they bill.
                if platform_version
                    .drive
                    .methods
                    .document
                    .delete
                    .delete_document_for_contract_operations
                    == 0
                {
                    return Ok(operations);
                }
                drive_operations.append(&mut operations);
                Ok(drive_operations)
            }
            DocumentOperationType::EraseDocument {
                document_id,
                contract_info,
                document_type_info,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                let mut operations = drive.erase_document_for_contract_operations(
                    document_id,
                    contract,
                    document_type,
                    block_info,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?;
                drive_operations.append(&mut operations);
                Ok(drive_operations)
            }
            DocumentOperationType::ForceDeleteDocument {
                document_id,
                contract_info,
                document_type_info,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                // Only history deletes use pending siblings to share the lazy lifecycle container.
                // Released force-delete handlers refuse history types.
                let previous_batch_operations = if document_type.documents_keep_history() {
                    previous_batch_operations
                } else {
                    None
                };

                // The deletion a document's own owner runs, without its `canBeDeleted` guard;
                // it removes the expirations tree entry of a type with a `ttl` itself.
                drive.force_delete_document_for_contract_operations(
                    document_id,
                    contract,
                    document_type,
                    block_info,
                    None,
                    previous_batch_operations,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )
            }
            DocumentOperationType::ForceDeleteReadDocument {
                consumed_document,
                contract_info,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = DocumentTypeInfo::DocumentTypeName(
                    consumed_document.document_type_name.clone(),
                )
                .resolve(contract)?;

                // Only history deletes use pending siblings to share the lazy lifecycle container.
                // Released force-delete handlers refuse history types.
                let previous_batch_operations = if document_type.documents_keep_history() {
                    previous_batch_operations
                } else {
                    None
                };

                force_delete_consumed_document_operations(
                    drive,
                    consumed_document,
                    contract,
                    document_type,
                    previous_batch_operations,
                    estimated_costs_only_with_layer_info,
                    block_info,
                    transaction,
                    platform_version,
                )
            }
            DocumentOperationType::DeleteIndexOnlyDocument {
                document_id,
                owner_id,
                data,
                contract_info,
                document_type_info,
            } => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let contract_resolved_info = contract_info.resolve(
                    drive,
                    block_info,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let contract = contract_resolved_info.as_ref();
                let document_type = document_type_info.resolve(contract)?;

                // Reconstruct the document the entries were written from.
                let document = Drive::index_only_document_from_values(document_id, owner_id, data)?;

                drive.delete_index_only_document_for_contract_operations_without_ttl_drain(
                    document,
                    contract,
                    document_type,
                    None,
                    estimated_costs_only_with_layer_info,
                    block_info.time_ms,
                    transaction,
                    platform_version,
                )
            }
            DocumentOperationType::MultipleDocumentOperationsForSameContractDocumentType {
                document_operations,
            } => {
                let DocumentOperationsForContractDocumentType {
                    operations,
                    contract,
                    document_type,
                } = document_operations;

                let mut drive_operations = vec![];
                for document_operation in operations {
                    match document_operation {
                        DocumentOperation::AddOperation {
                            owned_document_info,
                            override_document,
                        } => {
                            let document_and_contract_info = DocumentAndContractInfo {
                                owned_document_info,
                                contract,
                                document_type,
                            };
                            let mut operations = drive
                                .add_document_for_contract_operations_without_ttl_drain(
                                    document_and_contract_info,
                                    override_document,
                                    block_info,
                                    &mut Some(&mut drive_operations),
                                    estimated_costs_only_with_layer_info,
                                    transaction,
                                    platform_version,
                                )?;
                            drive_operations.append(&mut operations);
                        }
                        DocumentOperation::UpdateOperation(update_operation) => {
                            let UpdateOperationInfo {
                                document,
                                serialized_document,
                                owner_id,
                                storage_flags,
                            } = update_operation;

                            let document_info =
                                if let Some(serialized_document) = serialized_document {
                                    DocumentRefAndSerialization((
                                        document,
                                        serialized_document,
                                        storage_flags,
                                    ))
                                } else {
                                    DocumentRefInfo((document, storage_flags))
                                };
                            let document_and_contract_info = DocumentAndContractInfo {
                                owned_document_info: OwnedDocumentInfo {
                                    document_info,
                                    owner_id,
                                },
                                contract,
                                document_type,
                            };
                            let mut operations = drive
                                .update_document_for_contract_operations_without_ttl_drain(
                                    document_and_contract_info,
                                    block_info,
                                    &mut Some(&mut drive_operations),
                                    estimated_costs_only_with_layer_info,
                                    transaction,
                                    platform_version,
                                )?;
                            drive_operations.append(&mut operations);
                        }
                    }
                }
                Ok(drive_operations)
            }
        }
    }
}

/// A wrapper for an update operation
#[derive(Clone, Debug)]
pub struct UpdateOperationInfo<'a> {
    /// The document to update
    pub document: &'a Document,
    /// The document in pre-serialized form
    pub serialized_document: Option<&'a [u8]>,
    /// The owner id, if none is specified will try to recover from serialized document
    pub owner_id: Option<[u8; 32]>,
    /// Add storage flags (like epoch, owner id, etc)
    pub storage_flags: Option<Cow<'a, StorageFlags>>,
}
