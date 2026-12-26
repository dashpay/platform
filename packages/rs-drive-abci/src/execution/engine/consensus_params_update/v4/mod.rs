use crate::error::Error;
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0Setters;
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::platform_types::platform::Platform;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use tenderdash_abci::proto::types::ConsensusParams;

impl<C> Platform<C> {
    /// The parameters that were settled for the next block, when they differ from those of this
    /// one. An update names all of them.
    pub(super) fn consensus_params_update_v4(
        &self,
        context: &mut BlockExecutionContext,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ConsensusParams>, Error> {
        let schedule = self.required_block_schedule(transaction, platform_version)?;
        let [this, next, ..] = &schedule.rules;
        let update = self.scheduled_params(this, next, transaction, platform_version)?;
        if let Some(params) = &update {
            context.set_consensus_params_record(params.clone());
        }
        Ok(update)
    }
}
