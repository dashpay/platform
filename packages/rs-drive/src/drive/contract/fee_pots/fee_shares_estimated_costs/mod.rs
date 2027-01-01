mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::version::drive_versions::DriveVersion;
use grovedb::EstimatedLayerCount;

impl Drive {
    /// Adds the layer information of a write to a contract's fee shares: the levels up to the
    /// contract, the contract's other tree, the fee shares tree and the holdings under it.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `holdings`: How many holdings the contract is estimated to have. Only a contract that
    ///   is being given its fee shares has a known number: one that has them already may hold
    ///   more than it has shares, since a holder that gave all of its shares away keeps its
    ///   holding until it claims what they earned.
    /// * `estimated_costs_only_with_layer_info`: The estimation map the layers are added to.
    /// * `drive_version`: The drive version.
    ///
    /// # Returns
    ///
    /// * `Ok(())` once the layers are described.
    /// * `Err(Error)` when the method version, or that of a nested estimation, is unknown, or
    ///   the drive version does not select fee shares.
    pub(crate) fn add_estimation_costs_for_contract_fee_shares(
        contract_id: [u8; 32],
        holdings: EstimatedLayerCount,
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        match drive_version
            .methods
            .contract
            .fee_shares
            .add_estimation_costs_for_contract_fee_shares
        {
            Some(0) => Self::add_estimation_costs_for_contract_fee_shares_v0(
                contract_id,
                holdings,
                estimated_costs_only_with_layer_info,
                drive_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_estimation_costs_for_contract_fee_shares".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "add_estimation_costs_for_contract_fee_shares".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
