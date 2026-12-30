mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareOffer;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl Drive {
    /// The operations that write one identity's offer of a contract's fee shares for sale, in
    /// place of the one stored or as a new one.
    ///
    /// The offer is written as given: whoever builds it judged it against the seller's
    /// holding. Two writes of one offer in a batch would keep only the last, so
    /// `apply_drive_operations` refuses such a batch.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `seller_id`: The identity offering the shares.
    /// * `offer`: The offer to store.
    /// * `estimated_costs_only_with_layer_info`: The estimation map, when only estimating.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Vec<LowLevelDriveOperation>)` with the write.
    /// * `Err(Error)` when the version is unknown or not active.
    pub fn set_contract_fee_share_offer_operations(
        &self,
        contract_id: Identifier,
        seller_id: Identifier,
        offer: &ContractFeeShareOffer,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .set_contract_fee_share_offer
        {
            Some(0) => self.set_contract_fee_share_offer_operations_v0(
                contract_id,
                seller_id,
                offer,
                estimated_costs_only_with_layer_info,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "set_contract_fee_share_offer_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "set_contract_fee_share_offer_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
