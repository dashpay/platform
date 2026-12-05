mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::version::drive_versions::DriveVersion;

impl Drive {
    /// Adds estimation costs for storing the public key of an address: the layers the key is
    /// written through, down to the tree of the stored public keys.
    ///
    /// # Parameters
    /// - `estimated_costs_only_with_layer_info`: A mutable reference to an `EstimatedLayers` storing
    ///   the `KeyInfoPath` and `EstimatedLayerInformation`.
    /// - `drive_version`: The drive version to use for method selection.
    ///
    /// # Returns
    /// - `Ok(())` if successful.
    /// - `Err(DriveError::VersionNotActive)` before protocol version 16.
    /// - `Err(DriveError::UnknownVersionMismatch)` if the method version doesn't match any known versions.
    pub(crate) fn add_estimation_costs_for_address_public_key_insert(
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        match drive_version
            .methods
            .address_funds
            .cost_estimation
            .for_address_public_key_insert
        {
            Some(0) => {
                Self::add_estimation_costs_for_address_public_key_insert_v0(
                    estimated_costs_only_with_layer_info,
                );
                Ok(())
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_estimation_costs_for_address_public_key_insert".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "add_estimation_costs_for_address_public_key_insert".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
