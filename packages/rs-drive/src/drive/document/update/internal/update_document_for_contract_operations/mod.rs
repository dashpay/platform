mod v0;
mod v1;
mod v2;
mod v3;

use crate::drive::Drive;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::object_size_info::DocumentAndContractInfo;

use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::block::block_info::BlockInfo;

use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

/// Whether the indexes of a changed document over windows that expire see each other's
/// operations, so that several over the same grid may share the trees below a window
/// (`time_range_ttl.share_operations_between_updated_indexes`).
fn expiring_indexes_see_each_other(platform_version: &PlatformVersion) -> Result<bool, Error> {
    match platform_version
        .drive
        .methods
        .document
        .time_range_ttl
        .share_operations_between_updated_indexes
    {
        None => Ok(false),
        Some(0) => Ok(true),
        Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
            method: "share_operations_between_updated_indexes".to_string(),
            known_versions: vec![0],
            received: version,
        })),
    }
}

impl Drive {
    /// Updates a document for contract operations using bincode serialization
    ///
    /// # Parameters
    /// * `owned_document_info`: The document info to be updated.
    /// * `data_contract_id`: The identifier for the data contract.
    /// * `document_type_name`: The document type name.
    /// * `block_info`: The block info.
    /// * `apply`: Whether to apply the operation.
    /// * `transaction`: The transaction argument.
    /// * `drive_version`: The drive version to select the correct function version to run.
    ///
    /// # Returns
    /// * `Ok(FeeResult)` if the operation was successful.
    /// * `Err(DriveError::UnknownVersionMismatch)` if the drive version does not match known versions.
    pub(crate) fn update_document_for_contract_operations(
        &self,
        document_and_contract_info: DocumentAndContractInfo,
        block_info: &BlockInfo,
        previous_batch_operations: &mut Option<&mut Vec<LowLevelDriveOperation>>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        if estimated_costs_only_with_layer_info.is_none() {
            self.prepare_document_time_range_ttl(
                document_and_contract_info.contract,
                document_and_contract_info.document_type,
                block_info.time_ms,
                transaction,
                platform_version,
            )?;
        }
        self.update_document_for_contract_operations_without_ttl_drain(
            document_and_contract_info,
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
    pub(crate) fn update_document_for_contract_operations_without_ttl_drain(
        &self,
        document_and_contract_info: DocumentAndContractInfo,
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
            .update
            .update_document_for_contract_operations
        {
            0 => self.update_document_for_contract_operations_v0(
                document_and_contract_info,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            // v1 (platform v14+): branches materialized by key-changing
            // updates get the shared-prefix aggregate treatment
            // (continuation demotion + zero-contribution wrapping),
            // matching the v2 insert walkers. Also fixes the terminator
            // layout dispatch for null-bearing unique-index entries to
            // agree with the insert/delete walkers (`any_fields_null`
            // instead of `all_fields_null`, old-document nullness for
            // the old-entry delete, and the nullSearchable all-null
            // skip).
            1 => self.update_document_for_contract_operations_v1(
                document_and_contract_info,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            // v2 (platform v15): keeps the v1 shared-prefix index fixes
            // and addresses current keep-history documents directly in the
            // primary-key tree, handing unchanged index references to a new owner.
            2 => self.update_document_for_contract_operations_v2(
                document_and_contract_info,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            // v3 (platform v16+): v2, with the indexes over windows that expire seeing each
            // other's operations.
            3 => self.update_document_for_contract_operations_v3(
                document_and_contract_info,
                block_info,
                previous_batch_operations,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "update_document_for_contract_operations".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }
}
