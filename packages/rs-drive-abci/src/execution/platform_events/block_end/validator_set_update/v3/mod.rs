use crate::error::Error;
use crate::execution::engine::rules_change::term_update;
use crate::execution::types::block_execution_context::v0::{
    BlockExecutionContextV0Getters, BlockExecutionContextV0MutableGetters,
};
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::dashcore::QuorumHash;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
use tenderdash_abci::proto::abci::ValidatorSetUpdate;

impl<C> Platform<C> {
    /// The validators that were settled for the next block, when a new term starts with it. An
    /// update within a term names the same members: it brings keys and addresses that this node
    /// did not have.
    pub(super) fn validator_set_update_v3(
        &self,
        platform_state: &PlatformState,
        block_execution_context: &mut BlockExecutionContext,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ValidatorSetUpdate>, Error> {
        let schedule = self.required_block_schedule(transaction, platform_version)?;
        let [this, next, ..] = &schedule.rules;
        let term = self.validator_term(next.term, transaction, platform_version)?;
        let update = term_update(&term, block_execution_context.block_platform_state());
        if this.term == next.term {
            let is_new = update != term_update(&term, platform_state);
            return Ok(is_new.then_some(update));
        }
        let quorum_hash = QuorumHash::from_byte_array(term.quorum_hash);
        block_execution_context
            .block_platform_state_mut()
            .set_next_validator_set_quorum_hash(Some(quorum_hash));
        Ok(Some(update))
    }
}
