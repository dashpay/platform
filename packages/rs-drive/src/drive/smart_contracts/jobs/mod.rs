mod v0;

use crate::drive::smart_contracts::smart_contract_dispatch;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::smart_contract::job::ContractJob;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

/// A scheduled call whose time has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DueContractJob {
    /// The block time it is due at.
    pub due_at_ms: TimestampMillis,
    /// The contract that scheduled it.
    pub contract_id: Identifier,
    /// The job.
    pub job_id: Identifier,
}

impl Drive {
    /// One scheduled call of a contract.
    pub fn fetch_contract_job(
        &self,
        contract_id: Identifier,
        job_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractJob>, Error> {
        smart_contract_dispatch!(
            platform_version,
            jobs,
            "fetch_contract_job",
            self.fetch_contract_job_v0(
                contract_id,
                job_id,
                transaction,
                drive_operations,
                platform_version,
            )
        )
    }

    /// The scheduled calls due at `time_ms` or before, the longest due first.
    pub fn fetch_due_contract_jobs(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DueContractJob>, Error> {
        smart_contract_dispatch!(
            platform_version,
            jobs,
            "fetch_due_contract_jobs",
            self.fetch_due_contract_jobs_v0(time_ms, limit, transaction, platform_version)
        )
    }

    /// Stores a scheduled call and queues it for the time it is due.
    ///
    /// # Parameters
    /// - `previous_due_at_ms`: when it was due, for one that is stored already.
    /// - `payer_id`: who pays for the storage of the call, and gets its refund. One that is
    ///   stored already stays with who paid for it. Its place in the queue is paid for the time
    ///   until it is due, and not refunded.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn set_contract_job_operations(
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
        smart_contract_dispatch!(
            platform_version,
            jobs,
            "set_contract_job_operations",
            self.set_contract_job_operations_v0(
                contract_id,
                job_id,
                previous_due_at_ms,
                job,
                payer_id,
                block_info,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )
        )
    }

    /// Deletes a stored scheduled call, and its place in the queue.
    pub(crate) fn remove_contract_job_operations(
        &self,
        contract_id: Identifier,
        job_id: Identifier,
        job: &ContractJob,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            jobs,
            "remove_contract_job_operations",
            self.remove_contract_job_operations_v0(
                contract_id,
                job_id,
                job,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )
        )
    }
}
