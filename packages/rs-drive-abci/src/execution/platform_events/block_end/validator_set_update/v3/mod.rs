use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0Getters;
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::execution::types::validator_set_rotation::ValidatorSetRotation;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::validator_set::ValidatorSetExt;
use crate::rpc::core::CoreRPCLike;
use tenderdash_abci::proto::abci::ValidatorSetUpdate;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Announces the quorum `decide_validator_set_rotation` decided before the state transitions
    /// and recorded in the block's state. When the quorum goes on, it announces a change of one
    /// of its members, as generation 2 does.
    #[inline(always)]
    pub(super) fn validator_set_update_v3(
        &self,
        rotation: Option<ValidatorSetRotation>,
        platform_state: &PlatformState,
        block_execution_context: &BlockExecutionContext,
    ) -> Result<Option<ValidatorSetUpdate>, Error> {
        let block_platform_state = block_execution_context.block_platform_state();
        match rotation {
            None => Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "the next quorum is decided before the validator set update announces it",
            ))),
            Some(ValidatorSetRotation::To(quorum_hash)) => {
                let validator_set = block_platform_state
                    .validator_sets()
                    .get(&quorum_hash)
                    .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "the next quorum is one of the block's",
                    )))?;
                Ok(Some(validator_set.to_update()))
            }
            Some(ValidatorSetRotation::NoOtherQuorum) => Ok(None),
            Some(ValidatorSetRotation::NotDue) => {
                // Something may have changed, for example the IP or the ban status of a member
                let validator_set = block_platform_state.current_validator_set()?;
                Ok((validator_set != platform_state.current_validator_set()?)
                    .then(|| validator_set.to_update()))
            }
        }
    }
}
