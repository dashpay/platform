//! What a block does about contracts with code: it runs their code, for transactions and for
//! scheduled calls, and carries out what the evonodes decided about them.

mod execute_contract_invocation;
mod invocation_spending;
mod native_transaction_rules;
mod process_contract_events;
mod receipt;
mod recovery_obstacle;
mod run_contract_jobs;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::platform_events::state_transition_processing::filter_storage_refunds;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive::util::batch::DriveOperation;

pub(in crate::execution) use recovery_obstacle::recovery_obstacle;

/// The error for a transaction whose writes can no longer be undone: the block has to be
/// processed anew.
fn unrecoverable() -> Error {
    Error::Execution(ExecutionError::CandidateStateUnrecoverable)
}

/// Does something in the block's transaction, and undoes what it wrote unless `keep` says to
/// keep it.
fn undo_unless<T>(
    drive: &Drive,
    transaction: &Transaction,
    act: impl FnOnce() -> Result<T, Error>,
    keep: impl FnOnce(&T) -> bool,
) -> Result<T, Error> {
    let cache = &drive.cache.data_contracts;
    let rewrites = cache.block_rewrites();
    transaction
        .begin_undo_scope()
        .map_err(|_| unrecoverable())?;
    let result = act();
    if result.as_ref().is_ok_and(keep) {
        transaction
            .finish_undo_scope()
            .map_err(|_| unrecoverable())?;
    } else {
        transaction
            .rollback_undo_scope()
            .map_err(|_| unrecoverable())?;
        if cache.block_rewrites() != rewrites {
            cache.drop_block_modified_entries();
        }
    }
    result
}

/// Takes the refunds nobody can be paid out of the fee of some writes, and charges for the reads
/// that tell. The fee of whatever may delete something goes through this before it is used.
fn settle_refunds(
    drive: &Drive,
    fee: &mut FeeResult,
    transaction: &Transaction,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    filter_storage_refunds(
        fee,
        |id| Ok(drive.can_receive_fee_refund(id, Some(transaction), platform_version)?),
        platform_version,
    )
}

/// Writes something nobody pays for, and gives the refunds it frees to those who paid. `fees`
/// records that the fee pools owe them.
fn apply_unpaid(
    drive: &Drive,
    operations: Vec<SmartContractOperationType>,
    fees: &mut FeeResult,
    block_info: &BlockInfo,
    transaction: &Transaction,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    if operations.is_empty() {
        return Ok(());
    }
    let mut freed = drive.apply_drive_operations(
        operations
            .into_iter()
            .map(DriveOperation::SmartContractOperation)
            .collect(),
        true,
        block_info,
        Some(transaction),
        platform_version,
    )?;
    settle_refunds(drive, &mut freed, transaction, platform_version)?;
    drive.apply_fee_refunds(
        &freed.fee_refunds,
        block_info,
        Some(transaction),
        platform_version,
    )?;
    fees.fee_refunds.checked_add_assign(freed.fee_refunds)?;
    Ok(())
}

/// The error for something other records say is stored and is not.
fn missing(what: &str) -> Error {
    Error::Execution(ExecutionError::CorruptedDriveResponse(format!(
        "{what} is not stored"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::data_contracts::SystemDataContract;
    use std::sync::Arc;

    /// Building a contract anew takes long, and calls can fail one after the other.
    #[test]
    fn should_only_forget_the_contracts_the_block_rewrote_if_what_it_undoes_rewrote_one() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let drive = &platform.drive;
        let transaction = drive.grove.start_transaction();
        let contract_id = SystemDataContract::DPNS.id().to_buffer();
        let rewrite = || {
            Ok(drive.refresh_data_contract_cache_from_state(
                contract_id,
                Some(&transaction),
                platform_version,
            )?)
        };
        let held = || drive.cache.data_contracts.get(contract_id, true);
        rewrite().expect("expected to read the contract");
        let before = held().expect("expected the contract");

        undo_unless(drive, &transaction, || Ok(()), |()| false).expect("expected to undo nothing");
        assert!(Arc::ptr_eq(
            &before,
            &held().expect("expected the contract")
        ));
        undo_unless(drive, &transaction, rewrite, |()| false).expect("expected to undo it");
        assert!(held().is_none());
    }
}
