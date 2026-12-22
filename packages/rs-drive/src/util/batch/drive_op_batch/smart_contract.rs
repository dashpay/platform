use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::batch::drive_op_batch::DriveLowLevelOperationConverter;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::smart_contract::job::ContractJob;
use dpp::smart_contract::poll::ContractPoll;
use dpp::smart_contract::receipt::ContractReceipt;
use dpp::smart_contract::state::ContractExecutionState;
use dpp::smart_contract::version::ContractVersion;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

/// Operations on what is kept about contracts with code (protocol version 17). The operations
/// that replace something are told what they replace, which their caller read to decide them.
#[derive(Clone, Debug)]
pub enum SmartContractOperationType {
    /// Creates what a contract needs to have code. Its state is set in the same batch.
    AddExecutable {
        /// The contract.
        contract_id: Identifier,
    },
    /// Replaces the state of a contract.
    SetState {
        /// The contract.
        contract_id: Identifier,
        /// The state it replaces.
        previous: Option<Box<ContractExecutionState>>,
        /// The new state.
        state: Box<ContractExecutionState>,
    },
    /// Stores a module the contract does not have yet.
    AddModule {
        /// The contract.
        contract_id: Identifier,
        /// Its bytes.
        module: Vec<u8>,
    },
    /// Stores a version, or replaces its lifecycle.
    SetVersion {
        /// The contract.
        contract_id: Identifier,
        /// The number of the version.
        number: u32,
        /// The version.
        version: Box<ContractVersion>,
    },
    /// Puts credits in a bucket. A batch writes a bucket once, as the new amount is computed from
    /// the one stored before the batch.
    AddCredits {
        /// The contract.
        contract_id: Identifier,
        /// The bucket.
        bucket: String,
        /// How many.
        amount: Credits,
    },
    /// Takes credits out of a bucket, under the same rule.
    RemoveCredits {
        /// The contract.
        contract_id: Identifier,
        /// The bucket.
        bucket: String,
        /// How many.
        amount: Credits,
    },
    /// Stores the receipt of a call.
    AddReceipt {
        /// The contract.
        contract_id: Identifier,
        /// The receipt.
        receipt_id: Identifier,
        /// The receipt as it is stored.
        receipt: Box<ContractReceipt>,
        /// Who pays for the storage. They are owed a refund for a receipt that does not expire.
        payer_id: Identifier,
    },
    /// Deletes a receipt.
    RemoveReceipt {
        /// The contract.
        contract_id: Identifier,
        /// The receipt.
        receipt_id: Identifier,
        /// The receipt as it is stored.
        receipt: Box<ContractReceipt>,
    },
    /// Stores a scheduled call, or replaces it.
    SetJob {
        /// The contract.
        contract_id: Identifier,
        /// The job.
        job_id: Identifier,
        /// When the job it replaces was due.
        previous_due_at_ms: Option<TimestampMillis>,
        /// The job as it is stored.
        job: Box<ContractJob>,
        /// Who pays for the storage of a new one, and is owed its refund.
        payer_id: Identifier,
    },
    /// Deletes a scheduled call.
    RemoveJob {
        /// The contract.
        contract_id: Identifier,
        /// The job.
        job_id: Identifier,
        /// The job as it is stored.
        job: Box<ContractJob>,
    },
    /// Opens a poll.
    OpenPoll {
        /// The poll.
        poll_id: Identifier,
        /// The poll as it is stored.
        poll: Box<ContractPoll>,
    },
    /// Lets a poll without a deadline close at this block time. The block that closes it deletes
    /// its votes, so whoever ends a poll does not pay for as many as there happen to be.
    SetPollDeadline {
        /// The poll.
        poll_id: Identifier,
        /// The poll as it is stored.
        poll: Box<ContractPoll>,
        /// The block time.
        closes_at_ms: TimestampMillis,
    },
    /// Closes an open poll and deletes its votes. Never part of an estimate: evonodes vote, and
    /// blocks close polls, for free.
    ClosePoll {
        /// The poll.
        poll_id: Identifier,
        /// The poll as it is stored.
        poll: Box<ContractPoll>,
        /// What is kept of the poll, if anything.
        closed: Option<Box<ContractPoll>>,
    },
    /// Deletes some of what a wiped contract stored. Never part of an estimate.
    CleanWipedContract {
        /// The contract.
        contract_id: Identifier,
        /// The most elements it deletes.
        limit: u16,
    },
}

impl DriveLowLevelOperationConverter for SmartContractOperationType {
    fn into_low_level_drive_operations(
        self,
        drive: &Drive,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match self {
            SmartContractOperationType::AddExecutable { contract_id } => drive
                .add_contract_executable_operations(
                    contract_id,
                    estimated_costs_only_with_layer_info,
                    platform_version,
                ),
            SmartContractOperationType::SetState {
                contract_id,
                previous,
                state,
            } => drive.set_contract_execution_state_operations(
                contract_id,
                previous.as_deref(),
                &state,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            SmartContractOperationType::AddModule {
                contract_id,
                module,
            } => drive.add_contract_module_operations(
                contract_id,
                module,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            SmartContractOperationType::SetVersion {
                contract_id,
                number,
                version,
            } => drive.set_contract_version_operations(
                contract_id,
                number,
                &version,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            SmartContractOperationType::AddCredits {
                contract_id,
                bucket,
                amount,
            } => drive.add_to_contract_bucket_operations(
                contract_id,
                &bucket,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            SmartContractOperationType::RemoveCredits {
                contract_id,
                bucket,
                amount,
            } => drive.remove_from_contract_bucket_operations(
                contract_id,
                &bucket,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            SmartContractOperationType::AddReceipt {
                contract_id,
                receipt_id,
                receipt,
                payer_id,
            } => drive.add_contract_receipt_operations(
                contract_id,
                receipt_id,
                &receipt,
                payer_id,
                block_info,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            SmartContractOperationType::RemoveReceipt {
                contract_id,
                receipt_id,
                receipt,
            } => drive.remove_contract_receipt_operations(
                contract_id,
                receipt_id,
                &receipt,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            SmartContractOperationType::SetJob {
                contract_id,
                job_id,
                previous_due_at_ms,
                job,
                payer_id,
            } => drive.set_contract_job_operations(
                contract_id,
                job_id,
                previous_due_at_ms,
                &job,
                payer_id,
                block_info,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            SmartContractOperationType::RemoveJob {
                contract_id,
                job_id,
                job,
            } => drive.remove_contract_job_operations(
                contract_id,
                job_id,
                &job,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            SmartContractOperationType::OpenPoll { poll_id, poll } => drive
                .open_contract_poll_operations(
                    poll_id,
                    &poll,
                    estimated_costs_only_with_layer_info,
                    platform_version,
                ),
            SmartContractOperationType::SetPollDeadline {
                poll_id,
                poll,
                closes_at_ms,
            } => drive.set_contract_poll_deadline_operations(
                poll_id,
                &poll,
                closes_at_ms,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            SmartContractOperationType::ClosePoll {
                poll_id,
                poll,
                closed,
            } => drive.close_contract_poll_operations(
                poll_id,
                &poll,
                closed.as_deref(),
                transaction,
                platform_version,
            ),
            SmartContractOperationType::CleanWipedContract { contract_id, limit } => drive
                .clean_wiped_contract_operations(contract_id, limit, transaction, platform_version),
        }
    }
}
