use crate::error::Error;
use crate::platform_types::platform::Platform;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Prunes the anchors of the credit pool in every block that changed it. No interval is left:
    /// such a block looks only at what became old since the change before it.
    pub(super) fn prune_shielded_pool_anchors_v1(
        &self,
        block_height: u64,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let event_constants = &platform_version
            .drive_abci
            .validation_and_processing
            .event_constants;
        self.drive
            .prune_shielded_pool_anchors(
                block_height,
                event_constants.shielded_anchor_retention_blocks,
                transaction,
                platform_version,
            )
            .map_err(Error::Drive)
    }
}
