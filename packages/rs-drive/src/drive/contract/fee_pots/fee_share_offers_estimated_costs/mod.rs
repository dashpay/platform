mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::version::drive_versions::DriveVersion;

impl Drive {
    /// Adds the layer information of a write to a contract's offers of fee shares for sale:
    /// everything a write to its holdings describes
    /// (`add_estimation_costs_for_contract_fee_shares`, with as many holdings as offers), and
    /// the offers under the fee shares tree.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `offers`: How many offers the contract is estimated to have. An offer is of at least
    ///   one share its seller holds, so a contract has no more offers than shares.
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
        offers: u32,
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
                offers,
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
