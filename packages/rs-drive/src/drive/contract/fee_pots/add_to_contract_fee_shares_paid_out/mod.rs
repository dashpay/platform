mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::balances::credits::Credits;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// The operations that add `amount` credits to what a contract's shareholders were paid
    /// out of its owner fee pot.
    ///
    /// The caller takes the same credits out of the pot in the same batch, so what the pot
    /// ever took in (the pot and what was paid out) is unchanged. The new total is computed
    /// from the committed one, so `apply_drive_operations` merges every such write of one
    /// contract in a batch into one.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `amount`: The credits paid out.
    /// * `estimated_costs_only_with_layer_info`: The estimation map, when only estimating.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Vec<LowLevelDriveOperation>)` with the read and the write.
    /// * `Err(Error)` when the version is unknown or not active, a read fails, the contract
    ///   has no fee shares tree, or the total would not fit in 128 bits, which no number of
    ///   payouts reaches.
    pub fn add_to_contract_fee_shares_paid_out_operations(
        &self,
        contract_id: Identifier,
        amount: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .add_to_contract_fee_shares_paid_out
        {
            Some(0) => self.add_to_contract_fee_shares_paid_out_operations_v0(
                contract_id,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_to_contract_fee_shares_paid_out_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "add_to_contract_fee_shares_paid_out_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
