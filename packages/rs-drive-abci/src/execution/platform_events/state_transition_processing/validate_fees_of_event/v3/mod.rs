use crate::error::Error;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Protocol version 17: generation 2, and for an invocation of a contract the most its signer
    /// agreed to pay, which nothing but running it could tell more precisely.
    pub(super) fn validate_fees_of_event_v3(
        &self,
        event: &ExecutionEvent,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<FeeResult>, Error> {
        let ExecutionEvent::ContractInvocation(event) = event else {
            return self.validate_fees_of_event_v2(
                event,
                block_info,
                transaction,
                platform_version,
            );
        };
        let settled = self.settle_spending_of_contract_invocation(
            event,
            block_info,
            transaction,
            platform_version,
        )?;
        // The caller reads the estimate of a refused event too.
        let estimate = settled
            .data
            .map(|spending| FeeResult::new_from_processing_fee(spending.limit))
            .unwrap_or_default();
        Ok(ConsensusValidationResult::new_with_data_and_errors(
            estimate,
            settled.errors,
        ))
    }
}
