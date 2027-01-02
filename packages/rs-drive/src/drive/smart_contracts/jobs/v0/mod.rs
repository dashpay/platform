use super::DueContractJob;
use crate::drive::smart_contracts::paths::{due_key, ContractPart, SmartContractTree};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::job::ContractJob;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    pub(super) fn fetch_contract_job_v0(
        &self,
        contract_id: Identifier,
        job_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractJob>, Error> {
        self.read_smart_contract_record(
            SmartContractTree::contract_part(contract_id, ContractPart::Jobs),
            job_id.as_slice(),
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }

    pub(super) fn fetch_due_contract_jobs_v0(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DueContractJob>, Error> {
        let due = self.read_due_in_smart_contract_queue::<2>(
            SmartContractTree::DueJobs,
            time_ms,
            limit,
            transaction,
            &platform_version.drive,
        )?;
        Ok(due
            .into_iter()
            .map(|(due_at_ms, [contract_id, job_id])| DueContractJob {
                due_at_ms,
                contract_id,
                job_id,
            })
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn set_contract_job_operations_v0(
        &self,
        contract_id: Identifier,
        job_id: Identifier,
        previous_due_at_ms: Option<TimestampMillis>,
        job: &ContractJob,
        payer_id: Identifier,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let drive_version = &platform_version.drive;
        let jobs = SmartContractTree::contract_part(contract_id, ContractPart::Jobs);
        let mut storage_flags = Self::smart_contract_storage_flags(payer_id, block_info);
        if previous_due_at_ms.is_some() && estimated_costs_only_with_layer_info.is_none() {
            // Read at no charge: whoever replaces a job has read and paid for it.
            let payer = self.read_smart_contract_storage_payer(
                jobs,
                job_id.as_slice(),
                transaction,
                drive_version,
            )?;
            if let Some(payer) = payer {
                storage_flags.set_owner_id(payer);
            }
        }
        let mut drive_operations = vec![Self::write_smart_contract_element_operation(
            jobs,
            job_id.to_vec(),
            Element::new_item_with_flags(
                job.serialize_to_bytes()?,
                Some(storage_flags.to_element_flags()),
            ),
            estimated_costs_only_with_layer_info,
            drive_version,
        )?];
        let due_at_ms = job.v0().due_at_ms;
        if previous_due_at_ms == Some(due_at_ms) {
            return Ok(drive_operations);
        }
        if let Some(previous_due_at_ms) = previous_due_at_ms {
            self.delete_smart_contract_element_operations(
                SmartContractTree::DueJobs,
                &due_key(previous_due_at_ms, &[contract_id, job_id]),
                0,
                estimated_costs_only_with_layer_info,
                transaction,
                &mut drive_operations,
                drive_version,
            )?;
        }
        let queue = Self::write_smart_contract_element_operation(
            SmartContractTree::DueJobs,
            due_key(due_at_ms, &[contract_id, job_id]),
            Element::new_item(vec![]),
            estimated_costs_only_with_layer_info,
            drive_version,
        )?;
        drive_operations.extend(self.store_until(
            due_at_ms,
            vec![queue],
            block_info,
            platform_version,
        )?);
        Ok(drive_operations)
    }

    pub(super) fn remove_contract_job_operations_v0(
        &self,
        contract_id: Identifier,
        job_id: Identifier,
        job: &ContractJob,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations = vec![];
        self.delete_smart_contract_element_operations(
            SmartContractTree::contract_part(contract_id, ContractPart::Jobs),
            job_id.as_slice(),
            job.serialize_to_bytes()?.len() as u32,
            estimated_costs_only_with_layer_info,
            transaction,
            &mut drive_operations,
            &platform_version.drive,
        )?;
        self.delete_smart_contract_element_operations(
            SmartContractTree::DueJobs,
            &due_key(job.v0().due_at_ms, &[contract_id, job_id]),
            0,
            estimated_costs_only_with_layer_info,
            transaction,
            &mut drive_operations,
            &platform_version.drive,
        )?;
        Ok(drive_operations)
    }
}
