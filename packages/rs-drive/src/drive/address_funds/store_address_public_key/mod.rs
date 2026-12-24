mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Returns the operations that store `public_key` for `address`, so that later witnesses
    /// of the address can leave the key out.
    ///
    /// A key is stored once and never rewritten or removed: when the address already has a
    /// stored key, no operation is returned and nothing is charged for storage. Whether the
    /// key is the address's own is the caller's to have verified; a key that does not hash to
    /// the address is refused here as corrupted code execution, not stored.
    ///
    /// # Parameters
    /// - `address`: The `P2pqkh` address
    /// - `public_key`: The public key the address is the hash of
    /// - `estimated_costs_only_with_layer_info`: If `Some`, only estimates costs without applying.
    /// - `transaction`: The database transaction the stored key is looked up in.
    /// - `platform_version`: The platform version to select the correct function version to run.
    ///
    /// # Returns
    /// - `Ok(Vec<LowLevelDriveOperation>)` - The operations: the lookup, and the insert when
    ///   the address has no stored key.
    /// - `Err(DriveError::VersionNotActive)` before protocol version 16.
    /// - `Err(DriveError::UnknownVersionMismatch)` if the drive version does not match known versions.
    pub fn store_address_public_key_operations(
        &self,
        address: PlatformAddress,
        public_key: AddressPublicKey,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .address_funds
            .store_address_public_key
        {
            Some(0) => self.store_address_public_key_operations_v0(
                address,
                public_key,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_address_public_key_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_address_public_key_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
