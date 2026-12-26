mod v0;
mod v1;
mod v2;
mod v3;

pub(super) use v3::batch::BatchSettlement;
pub(in crate::execution::platform_events) use v3::refunds::filter_storage_refunds;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::platform_types::event_execution_result::EventExecutionResult;
use crate::platform_types::platform::Platform;
use std::collections::BTreeMap;

use crate::rpc::core::CoreRPCLike;
use dpp::address_funds::PlatformAddress;
use dpp::balances::credits::CreditOperation;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::fee::{fee_result::FeeResult, Credits};
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Execute a batch whose running conditions have already admitted settlement.
    pub(super) fn execute_batch_settlement(
        &self,
        settlement: BatchSettlement,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive_abci
            .methods
            .state_transition_processing
            .execute_event
        {
            3 => self.execute_batch_settlement_v3(
                settlement,
                block_info,
                transaction,
                platform_version,
            ),
            version => Err(ExecutionError::UnknownVersionMismatch {
                method: "execute_batch_settlement".into(),
                known_versions: vec![3],
                received: version,
            }
            .into()),
        }
    }

    /// Executes the given `event` based on the `block_info` and `transaction`.
    ///
    /// # Arguments
    ///
    /// * `event` - The execution event to be processed.
    /// * `block_info` - Information about the current block being processed.
    /// * `transaction` - The transaction associated with the execution event.
    /// * `address_balances_in_update` - Optional map to track address balance changes.
    /// * `block_credit_mints` - Accumulates the credits the applied operations mint into
    ///   Platform (`AddToSystemCredits`), which the block records as credit inflows for the
    ///   net daily withdrawal limit.
    /// * `platform_version` - A `PlatformVersion` reference that dictates which version of
    ///   the method to call.
    ///
    /// # Returns
    ///
    /// * `Result<ExecutionResult, Error>` - If the execution is successful, it returns an `ExecutionResult`
    ///   which can be one of the following variants: `SuccessfulPaidExecution`, `SuccessfulFreeExecution`, or
    ///   `ConsensusExecutionError`. If the execution fails, it returns an `Error`.
    ///
    /// # Errors
    ///
    /// This function may return an `Error` variant if there is a problem with the drive operations or
    /// an internal error occurs.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::execution) fn execute_event(
        &self,
        event: ExecutionEvent,
        consensus_errors: Vec<ConsensusError>,
        block_info: &BlockInfo,
        transaction: &Transaction,
        address_balances_in_update: Option<&mut BTreeMap<PlatformAddress, CreditOperation>>,
        block_credit_mints: &mut Credits,
        platform_version: &PlatformVersion,
    ) -> Result<EventExecutionResult, Error> {
        match platform_version
            .drive_abci
            .methods
            .state_transition_processing
            .execute_event
        {
            0 => self.execute_event_v0(
                event,
                consensus_errors,
                block_info,
                transaction,
                address_balances_in_update,
                block_credit_mints,
                platform_version,
            ),
            1 => self.execute_event_v1(
                event,
                consensus_errors,
                block_info,
                transaction,
                address_balances_in_update,
                block_credit_mints,
                platform_version,
            ),
            2 => self.execute_event_v2(
                event,
                consensus_errors,
                block_info,
                transaction,
                address_balances_in_update,
                block_credit_mints,
                platform_version,
            ),
            3 => self.execute_event_v3(
                event,
                consensus_errors,
                block_info,
                transaction,
                address_balances_in_update,
                block_credit_mints,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "execute_event".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }
}
