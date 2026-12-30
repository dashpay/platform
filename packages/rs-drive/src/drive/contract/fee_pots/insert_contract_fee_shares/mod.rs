mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::storage_flags::StorageFlags;
use dpp::data_contract::config::fee_shares::ContractFeeShares;
use dpp::version::PlatformVersion;

impl Drive {
    /// Adds the operations that create the fee shares tree of a contract, under key `80` of the
    /// contract's other tree (`[64, id, 2]`): one holding per allocation of the declaration,
    /// with its shares, nothing settled and nothing unclaimed; the empty tree of the offers;
    /// and what the shareholders were paid out, 0.
    ///
    /// Called by the insertion of a contract that declares fee shares and by the update that
    /// adds the declaration to a contract that had none. A declaration never changes
    /// afterwards, so nothing calls this for a contract whose fee shares tree exists: the
    /// holdings then say who holds what, and writing the allocations again would undo every
    /// transfer.
    ///
    /// The caller has checked the declaration (`ContractFeeShares::validate`): two allocations
    /// to one identity would be two writes of one key, which GroveDB refuses.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract.
    /// * `fee_shares`: The contract's fee shares declaration.
    /// * `storage_flags`: The flags of the contract's trees.
    /// * `estimated_costs_only_with_layer_info`: The estimation map for a dry run.
    /// * `batch_operations`: The operations accumulator.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(())` with the operations appended.
    /// * `Err(Error)` when the version is unknown, the platform version does not select fee
    ///   shares, or an operation cannot be built.
    pub fn insert_contract_fee_shares_operations(
        &self,
        contract_id: [u8; 32],
        fee_shares: &ContractFeeShares,
        storage_flags: Option<&StorageFlags>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        batch_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .insert_contract_fee_shares
        {
            Some(0) => self.insert_contract_fee_shares_operations_v0(
                contract_id,
                fee_shares,
                storage_flags,
                estimated_costs_only_with_layer_info,
                batch_operations,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "insert_contract_fee_shares_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "insert_contract_fee_shares_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
