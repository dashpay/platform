mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Carries out what is due about contracts with code: the evonodes' decisions, the
    /// activation of new versions, and the removal of what is no longer kept. Only the votes
    /// earlier blocks recorded count.
    ///
    /// # Returns
    /// What the fee pools gain, which are the credits of wiped contracts, and what they owe for
    /// refunds that were paid out.
    pub(crate) fn process_contract_events(
        &self,
        block_platform_state: &PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive_abci
            .methods
            .smart_contracts
            .process_contract_events
        {
            None => Ok(FeeResult::default()),
            Some(0) => self.process_contract_events_v0(
                block_platform_state,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "process_contract_events".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
