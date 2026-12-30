mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::version::drive_versions::DriveVersion;

impl Drive {
    /// Adds the layer information of a write to a contract's offers of fee shares for sale:
    /// everything a write to its holdings describes
    /// (`add_estimation_costs_for_contract_fee_shares`), and the offers under the fee shares
    /// tree.
    ///
    /// Both layers are estimated as trees that may be full. A contract that has its fee shares
    /// may hold more holdings than it has shares, since a holder that gave all of its shares
    /// away keeps its holding until it claims what they earned; and although an offer is of at
    /// least one share its seller holds, so that a contract has no more offers than shares, the
    /// offers are estimated the same way rather than at that bound.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `estimated_costs_only_with_layer_info`: The estimation map the layers are added to.
    /// * `drive_version`: The drive version.
    ///
    /// # Returns
    ///
    /// * `Ok(())` once the layers are described.
    /// * `Err(Error)` when the method version, or that of a nested estimation, is unknown, or
    ///   the drive version does not select fee shares.
    pub(crate) fn add_estimation_costs_for_contract_fee_share_offers(
        contract_id: [u8; 32],
        estimated_costs_only_with_layer_info: &mut EstimatedLayers,
        drive_version: &DriveVersion,
    ) -> Result<(), Error> {
        match drive_version
            .methods
            .contract
            .fee_shares
            .add_estimation_costs_for_contract_fee_share_offers
        {
            Some(0) => Self::add_estimation_costs_for_contract_fee_share_offers_v0(
                contract_id,
                estimated_costs_only_with_layer_info,
                drive_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_estimation_costs_for_contract_fee_share_offers".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "add_estimation_costs_for_contract_fee_share_offers".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
