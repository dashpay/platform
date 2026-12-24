mod v0;

use crate::drive::Drive;
use crate::error::{drive::DriveError, Error};
use crate::fees::op::LowLevelDriveOperation;
use dpp::block::epoch::Epoch;
use dpp::fee::fee_result::FeeResult;
use dpp::version::drive_versions::DriveVersion;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Whether `identity_id` is already listed under `public_key_hash` among the key hashes
    /// that are not unique, and what the lookup costs: the identity holds a key of a
    /// non-unique type with that hash, enabled or disabled. An identity cannot be listed under
    /// one hash twice, so a state transition adding such a key again is for validation to
    /// refuse, and validation charges the fee returned here.
    ///
    /// # Parameters
    /// - `public_key_hash`: the hash of the key's data.
    /// - `identity_id`: the identity to look for under that hash.
    /// - `epoch`: the epoch whose fee multiplier prices the lookup.
    /// - `transaction`: the transaction to read in.
    /// - `platform_version`: selects the generation of the lookup and the fee schedule.
    ///
    /// # Returns
    /// Whether the identity is listed under the hash, and the fee of the lookup.
    pub fn has_non_unique_public_key_hash_already_for_identity_with_costs(
        &self,
        public_key_hash: [u8; 20],
        identity_id: [u8; 32],
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(bool, FeeResult), Error> {
        let mut drive_operations = vec![];
        let already_for_identity = self
            .has_non_unique_public_key_hash_already_for_identity_operations(
                public_key_hash,
                identity_id,
                transaction,
                &mut drive_operations,
                &platform_version.drive,
            )?;
        let fee = self.calculate_fee(None, Some(drive_operations), epoch, platform_version)?;
        Ok((already_for_identity, fee))
    }

    /// Checks if a key with a given public key hash already exists in the non-unique set for a specific identity.
    ///
    /// This function uses the versioning system to call the appropriate handler based on the provided `DriveVersion`.
    ///
    /// # Arguments
    ///
    /// * `public_key_hash` - Public key hash to be checked.
    /// * `identity_id` - Identity ID to be checked.
    /// * `transaction` - Transaction arguments.
    /// * `drive_operations` - A mutable reference to a vector of drive operations.
    /// * `drive_version` - A reference to the drive version.
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a boolean value indicating the existence of the public key hash, otherwise an `Error` if the operation fails or the version is not supported.
    pub(crate) fn has_non_unique_public_key_hash_already_for_identity_operations(
        &self,
        public_key_hash: [u8; 20],
        identity_id: [u8; 32],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<bool, Error> {
        match drive_version
            .methods
            .identity
            .fetch
            .public_key_hashes
            .has_non_unique_public_key_hash_already_for_identity
        {
            0 => self.has_non_unique_public_key_hash_already_for_identity_operations_v0(
                public_key_hash,
                identity_id,
                transaction,
                drive_operations,
                drive_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "has_non_unique_public_key_hash_already_for_identity_operations"
                    .to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
