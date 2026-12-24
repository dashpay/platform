mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_random_requests::BlockRandomRequests;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Draws a block's random values from its random beacon (protocol version 17), once every
    /// transition of the block is accepted: it fills the `sys.random` properties of the
    /// documents the block created (`Drive::draw_random_document_properties`), then settles
    /// the block's random token transfers and mints (`Drive::settle_random_token_amounts`).
    /// Nobody pays: each transition paid for its execution with the placeholder or the
    /// reservation.
    ///
    /// The beacon is a threshold signature of the block's quorum, which the caller has
    /// verified.
    ///
    /// # Parameters
    /// - `beacon`: the block's random beacon.
    /// - `random_requests`: what the block's transitions ask the beacon for, in the order the
    ///   block executed them.
    /// - `block_info`: the block.
    /// - `transaction`: the block's transaction, holding the state its execution left.
    /// - `platform_version`: selects the method version; `None` before protocol version 17.
    ///
    /// # Returns
    /// `Ok(())` once the values are drawn; the caller reads the root hash.
    // Nothing hands a block its beacon yet
    #[allow(dead_code)]
    pub(crate) fn apply_random_beacon(
        &self,
        beacon: &[u8],
        random_requests: &BlockRandomRequests,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive_abci
            .methods
            .block_end
            .apply_random_beacon
        {
            Some(0) => self.apply_random_beacon_v0(
                beacon,
                random_requests,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "apply_random_beacon".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "apply_random_beacon".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
