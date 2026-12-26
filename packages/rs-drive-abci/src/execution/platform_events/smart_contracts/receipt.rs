use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::platform_value::{BinaryData, Identifier};
use dpp::smart_contract::abi::manifest::{Manifest, ReceiptPolicy};
use dpp::smart_contract::receipt::{
    ContractCallFailure, ContractCallOutcome, ContractInvocation, ContractReceipt,
    ContractReceiptV0, ReturnedValue,
};
use dpp::smart_contract::ComputationUnits;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive::util::batch::DriveOperation;
use drive_contracts::profile::limits;

/// The bytes a stored failure takes beside the message of the contract.
const FAILURE_OVERHEAD: usize = 64;

/// The call a receipt is about.
#[derive(Clone, Copy)]
pub(super) struct ReceiptSubject<'a> {
    pub contract_id: Identifier,
    pub source: ContractInvocation,
    pub version: u32,
    pub manifest: &'a Manifest,
    pub method: &'a str,
    /// Who pays for the storage, and is owed its refund.
    pub payer_id: Identifier,
}

/// How the call went.
pub(super) struct ReceiptContent {
    pub outcome: Result<Vec<u8>, ContractCallFailure>,
    pub units: ComputationUnits,
    pub fee: Credits,
}

impl ReceiptSubject<'_> {
    /// What storing the longest receipt of the call costs. Kept back from what the call may
    /// spend, so that its receipt can always be stored.
    pub(super) fn reserve(
        &self,
        drive: &Drive,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let limits = &limits(platform_version)?.call;
        let longest = (limits.max_receipt_return_bytes as usize)
            .max(limits.max_message_bytes as usize + FAILURE_OVERHEAD);
        let outcome = ContractCallOutcome::Succeeded {
            returned: ReturnedValue::Bytes {
                bytes: BinaryData::new(vec![0; longest]),
            },
        };
        self.apply(
            drive,
            outcome,
            (ComputationUnits::MAX, Credits::MAX),
            false,
            block_info,
            transaction,
            platform_version,
        )
    }

    /// Stores the receipt, unless the contract keeps none. Returns what that costs.
    pub(super) fn store(
        &self,
        drive: &Drive,
        content: ReceiptContent,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let limits = &limits(platform_version)?.call;
        let outcome = match content.outcome {
            Ok(returned) => ContractCallOutcome::Succeeded {
                returned: ReturnedValue::new(returned, limits.max_receipt_return_bytes as usize),
            },
            Err(failure) => ContractCallOutcome::Failed { failure },
        };
        self.apply(
            drive,
            outcome,
            (content.units, content.fee),
            true,
            block_info,
            transaction,
            platform_version,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply(
        &self,
        drive: &Drive,
        outcome: ContractCallOutcome,
        (units, fee): (ComputationUnits, Credits),
        apply: bool,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let expires_at_ms = match self.manifest.policy().receipts {
            ReceiptPolicy::Discard => return Ok(FeeResult::default()),
            ReceiptPolicy::Keep => None,
            ReceiptPolicy::KeepFor(kept_ms) => Some(block_info.time_ms.saturating_add(kept_ms)),
        };
        let receipt = ContractReceipt::V0(ContractReceiptV0 {
            invocation: self.source,
            version: self.version,
            method: self.method.to_string(),
            outcome,
            units,
            fee,
            block_height: block_info.height,
            block_time_ms: block_info.time_ms,
            core_block_height: block_info.core_height,
            expires_at_ms,
        });
        let operation =
            DriveOperation::SmartContractOperation(SmartContractOperationType::AddReceipt {
                contract_id: self.contract_id,
                receipt_id: self.source.receipt_id(self.contract_id),
                receipt: Box::new(receipt),
                payer_id: self.payer_id,
            });
        Ok(drive.apply_drive_operations(
            vec![operation],
            apply,
            block_info,
            transaction,
            platform_version,
        )?)
    }
}
