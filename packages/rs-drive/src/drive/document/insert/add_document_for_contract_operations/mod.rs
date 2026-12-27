mod v0;
mod v1;
mod v2;

use crate::drive::document::time_range_ttl::WrittenDocument;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::object_size_info::{DocumentAndContractInfo, DocumentInfoV0Methods};
use dpp::block::block_info::BlockInfo;

use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Gathers the operations to add a document to a contract.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_document_for_contract_operations(
        &self,
        document_and_contract_info: DocumentAndContractInfo,
        override_document: bool,
        block_info: &BlockInfo,
        previous_batch_operations: &mut Option<&mut Vec<LowLevelDriveOperation>>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        if estimated_costs_only_with_layer_info.is_none() {
            let document = &document_and_contract_info.owned_document_info.document_info;
            let written = document.get_borrowed_document();
            let written = written.map_or(WrittenDocument::Unknown, WrittenDocument::Known);
            self.prepare_document_time_range_ttl(
                document_and_contract_info.contract,
                document_and_contract_info.document_type,
                written,
                block_info.time_ms,
                transaction,
                platform_version,
            )?;
        }
        self.add_document_for_contract_operations_without_ttl_drain(
            document_and_contract_info,
            override_document,
            block_info,
            previous_batch_operations,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )
    }

    /// Build against post-drain state. The caller must prepare the whole
    /// batch before invoking this method; no cleanup occurs during conversion.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_document_for_contract_operations_without_ttl_drain(
        &self,
        document_and_contract_info: DocumentAndContractInfo,
        override_document: bool,
        block_info: &BlockInfo,
        previous_batch_operations: &mut Option<&mut Vec<LowLevelDriveOperation>>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .document
            .insert
            .add_document_for_contract_operations
        {
            0 => self.add_document_for_contract_operations_v0(
                document_and_contract_info,
                override_document,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            // v1 (protocol version 14): v0 plus preallocated index trees for
            // refersTo-bound `preallocated` indexes of referring indexOnly
            // document types.
            1 => self.add_document_for_contract_operations_v1(
                document_and_contract_info,
                override_document,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            // v2: a fresh insert of a keep-history document never lets the
            // caller's override skip the primary-storage checks, so a deleted
            // document's retained revisions cannot be written over.
            2 => self.add_document_for_contract_operations_v2(
                document_and_contract_info,
                override_document,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_document_for_contract_operations".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}
