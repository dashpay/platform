mod v0;
mod v1;

use crate::drive::shielded::paths::{
    shielded_credit_pool_anchors_by_height_path, shielded_credit_pool_anchors_by_height_path_vec,
    shielded_credit_pool_anchors_path, token_shielded_pool_anchors_by_height_path,
    token_shielded_pool_anchors_by_height_path_vec, token_shielded_pool_anchors_path,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::Transaction;

impl Drive {
    /// Prunes the anchors of the shielded credit pool that were recorded more than
    /// `retained_blocks` before `block_height`, from the anchors-by-height tree
    /// (`block_height -> anchor_bytes`) and from the primary anchors tree
    /// (`anchor_bytes -> block_height`). The newest one always stays. From generation 1 on,
    /// which only looks at the pool in a block that recorded an anchor, so do those that the
    /// marks of blocks by time keep.
    ///
    /// The caller is responsible for determining whether pruning should happen.
    ///
    /// # Parameters
    /// - `block_height`: The height of the block
    /// - `retained_blocks`: For how many blocks every anchor stays
    /// - `transaction`: The GroveDB transaction
    /// - `platform_version`: The platform version for dispatch
    pub fn prune_shielded_pool_anchors(
        &self,
        block_height: u64,
        retained_blocks: u64,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version.drive.methods.shielded.prune_anchors {
            0 => self.prune_shielded_pool_anchors_v0(
                block_height.saturating_sub(retained_blocks),
                transaction,
                platform_version,
            ),
            1 => self.prune_pool_anchors_v1(
                &shielded_credit_pool_anchors_path(),
                &shielded_credit_pool_anchors_by_height_path(),
                shielded_credit_pool_anchors_by_height_path_vec(),
                block_height,
                retained_blocks,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prune_shielded_pool_anchors".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

impl Drive {
    /// Prunes a TOKEN shielded pool's anchors, as [`Drive::prune_shielded_pool_anchors`] does and
    /// with the same versioning.
    pub fn prune_token_shielded_pool_anchors(
        &self,
        token_id: [u8; 32],
        block_height: u64,
        retained_blocks: u64,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version.drive.methods.shielded.prune_anchors {
            0 => self.prune_pool_anchors_v0(
                &token_shielded_pool_anchors_path(&token_id),
                &token_shielded_pool_anchors_by_height_path(&token_id),
                token_shielded_pool_anchors_by_height_path_vec(token_id),
                block_height.saturating_sub(retained_blocks),
                transaction,
                platform_version,
            ),
            1 => self.prune_pool_anchors_v1(
                &token_shielded_pool_anchors_path(&token_id),
                &token_shielded_pool_anchors_by_height_path(&token_id),
                token_shielded_pool_anchors_by_height_path_vec(token_id),
                block_height,
                retained_blocks,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prune_token_shielded_pool_anchors".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
