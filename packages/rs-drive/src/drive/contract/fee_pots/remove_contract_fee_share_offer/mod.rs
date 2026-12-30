mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// The operations that remove one identity's offer of a contract's fee shares for sale:
    /// one it withdrew, one that was bought up, or one of a seller left with no shares.
    ///
    /// An offer carries no storage flags, so its removal refunds nobody.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `seller_id`: The identity whose offer is removed.
    /// * `estimated_costs_only_with_layer_info`: The estimation map, when only estimating.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Vec<LowLevelDriveOperation>)` with the removal.
    /// * `Err(Error)` when the version is unknown or not active, or a read fails.
    pub fn remove_contract_fee_share_offer_operations(
        &self,
        contract_id: Identifier,
        seller_id: Identifier,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .remove_contract_fee_share_offer
        {
            Some(0) => self.remove_contract_fee_share_offer_operations_v0(
                contract_id,
                seller_id,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "remove_contract_fee_share_offer_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "remove_contract_fee_share_offer_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
