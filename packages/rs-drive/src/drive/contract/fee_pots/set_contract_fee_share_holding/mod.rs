mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareHolding;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl Drive {
    /// The operations that write one identity's holding of a contract's fee shares, in place
    /// of the one stored or as a new one.
    ///
    /// The holding is written as given: whoever builds it read the stored one and settled it.
    /// Two writes of one holding in a batch would keep only the last, so
    /// `apply_drive_operations` refuses such a batch.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `identity_id`: The holder.
    /// * `holding`: The holding to store.
    /// * `estimated_costs_only_with_layer_info`: The estimation map, when only estimating.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Vec<LowLevelDriveOperation>)` with the write.
    /// * `Err(Error)` when the version is unknown or not active.
    pub fn set_contract_fee_share_holding_operations(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
        holding: &ContractFeeShareHolding,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .set_contract_fee_share_holding
        {
            Some(0) => self.set_contract_fee_share_holding_operations_v0(
                contract_id,
                identity_id,
                holding,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "set_contract_fee_share_holding_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "set_contract_fee_share_holding_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
