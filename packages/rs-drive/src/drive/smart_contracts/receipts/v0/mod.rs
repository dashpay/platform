use crate::drive::smart_contracts::paths::{due_key, ContractPart, SmartContractTree};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::receipt::ContractReceipt;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    pub(super) fn fetch_contract_receipt_v0(
        &self,
        contract_id: Identifier,
        receipt_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractReceipt>, Error> {
        self.read_smart_contract_record(
            SmartContractTree::contract_part(contract_id, ContractPart::Receipts),
            receipt_id.as_slice(),
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn add_contract_receipt_operations_v0(
        &self,
        contract_id: Identifier,
        receipt_id: Identifier,
        receipt: &ContractReceipt,
        payer_id: Identifier,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let write = Self::write_smart_contract_element_operation(
            SmartContractTree::contract_part(contract_id, ContractPart::Receipts),
            receipt_id.to_vec(),
            Element::new_item_with_flags(
                receipt.serialize_to_bytes()?,
                Some(Self::smart_contract_storage_flags(payer_id, block_info).to_element_flags()),
            ),
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )?;
        let Some(expires_at_ms) = receipt.v0().expires_at_ms else {
            return Ok(vec![write]);
        };
        let queue = Self::write_smart_contract_element_operation(
            SmartContractTree::ReceiptDeadlines,
            due_key(expires_at_ms, &[contract_id, receipt_id]),
            Element::new_item(vec![]),
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )?;
        let mut drive_operations = self.store_until(
            expires_at_ms,
            vec![write, queue],
            block_info,
            platform_version,
        )?;
        // The block that removes it has nobody to charge.
        drive_operations.push(LowLevelDriveOperation::PreCalculatedFeeResult(
            FeeResult::new_from_processing_fee(
                platform_version
                    .fee_version
                    .smart_contract
                    .receipt_removal_fee,
            ),
        ));
        Ok(drive_operations)
    }

    pub(super) fn remove_contract_receipt_operations_v0(
        &self,
        contract_id: Identifier,
        receipt_id: Identifier,
        receipt: &ContractReceipt,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations = vec![];
        self.delete_smart_contract_element_operations(
            SmartContractTree::contract_part(contract_id, ContractPart::Receipts),
            receipt_id.as_slice(),
            receipt.serialize_to_bytes()?.len() as u32,
            estimated_costs_only_with_layer_info,
            transaction,
            &mut drive_operations,
            &platform_version.drive,
        )?;
        if let Some(expires_at_ms) = receipt.v0().expires_at_ms {
            self.delete_smart_contract_element_operations(
                SmartContractTree::ReceiptDeadlines,
                &due_key(expires_at_ms, &[contract_id, receipt_id]),
                0,
                estimated_costs_only_with_layer_info,
                transaction,
                &mut drive_operations,
                &platform_version.drive,
            )?;
        }
        Ok(drive_operations)
    }

    pub(super) fn fetch_expired_contract_receipts_v0(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<(Identifier, Identifier)>, Error> {
        let due = self.read_due_in_smart_contract_queue::<2>(
            SmartContractTree::ReceiptDeadlines,
            time_ms,
            limit,
            transaction,
            &platform_version.drive,
        )?;
        Ok(due
            .into_iter()
            .map(|(_, [contract_id, receipt_id])| (contract_id, receipt_id))
            .collect())
    }
}
