mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use dpp::reduced_platform_state::ReducedPlatformState;
use dpp::version::PlatformVersion;
use drive::query::TransactionArg;

impl<C> Platform<C> {
    /// Store the reduced platform state in the replicated grovedb state. Refused with
    /// `VersionNotActive` at a protocol version that has no reduced state.
    pub fn store_reduced_platform_state(
        &self,
        state: &ReducedPlatformState,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive_abci
            .methods
            .platform_state_storage
            .store_reduced_platform_state
        {
            Some(0) => self.store_reduced_platform_state_v0(state, transaction, platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "store_reduced_platform_state".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "store_reduced_platform_state".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
