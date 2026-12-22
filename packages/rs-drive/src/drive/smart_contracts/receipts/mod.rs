mod v0;

use crate::drive::smart_contracts::smart_contract_dispatch;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::storage_flags::StorageFlags;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::smart_contract::receipt::ContractReceipt;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// One receipt of a contract.
    pub fn fetch_contract_receipt(
        &self,
        contract_id: Identifier,
        receipt_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractReceipt>, Error> {
        smart_contract_dispatch!(
            platform_version,
            receipts,
            "fetch_contract_receipt",
            self.fetch_contract_receipt_v0(
                contract_id,
                receipt_id,
                transaction,
                drive_operations,
                platform_version,
            )
        )
    }

    /// Stores the receipt of a call, and queues it for the time it is deleted at, if any.
    ///
    /// # Parameters
    /// - `payer_id`: who pays for the storage. They get its refund when the contract deletes a
    ///   receipt it keeps for good. One that expires pays for its time and is not refunded.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_contract_receipt_operations(
        &self,
        contract_id: Identifier,
        receipt_id: Identifier,
        receipt: &ContractReceipt,
        payer_id: Identifier,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            receipts,
            "add_contract_receipt_operations",
            self.add_contract_receipt_operations_v0(
                contract_id,
                receipt_id,
                receipt,
                payer_id,
                block_info,
                estimated_costs_only_with_layer_info,
                platform_version,
            )
        )
    }

    /// Deletes a stored receipt, and its place in the queue of the receipts that expire.
    pub(crate) fn remove_contract_receipt_operations(
        &self,
        contract_id: Identifier,
        receipt_id: Identifier,
        receipt: &ContractReceipt,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            receipts,
            "remove_contract_receipt_operations",
            self.remove_contract_receipt_operations_v0(
                contract_id,
                receipt_id,
                receipt,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )
        )
    }

    /// The receipts whose time ran out at `time_ms` or before, the longest due first.
    pub fn fetch_expired_contract_receipts(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<(Identifier, Identifier)>, Error> {
        smart_contract_dispatch!(
            platform_version,
            receipts,
            "fetch_expired_contract_receipts",
            self.fetch_expired_contract_receipts_v0(time_ms, limit, transaction, platform_version)
        )
    }

    /// The storage flags of a record that `payer_id` pays for in this block.
    pub(crate) fn smart_contract_storage_flags(
        payer_id: Identifier,
        block_info: &BlockInfo,
    ) -> StorageFlags {
        StorageFlags::new_single_epoch(block_info.epoch.index, Some(payer_id.to_buffer()))
    }
}
