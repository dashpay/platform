mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareHolding;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::block::epoch::Epoch;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads one identity's holding of a contract's fee shares: `None` when the identity holds
    /// none, and when the contract declares no fee shares.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract.
    /// * `identity_id`: The holder.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Option<ContractFeeShareHolding>)` with the holding, if any.
    /// * `Err(Error)` when the version is unknown or not active, a read fails or the stored
    ///   holding is malformed.
    pub fn fetch_contract_fee_share_holding(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractFeeShareHolding>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_share_holding
        {
            Some(0) => self.fetch_contract_fee_share_holding_add_to_operations_v0(
                contract_id,
                identity_id,
                transaction,
                &mut vec![],
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_share_holding".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_share_holding".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// [`Drive::fetch_contract_fee_share_holding`] with the fee of the read, so that consensus
    /// validation can bill it.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract.
    /// * `identity_id`: The holder.
    /// * `epoch`: The epoch the fee is priced for.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((FeeResult, Option<ContractFeeShareHolding>))` with the fee and the holding, if
    ///   any.
    /// * `Err(Error)` when the version is unknown or not active, a read fails or the stored
    ///   holding is malformed.
    pub fn fetch_contract_fee_share_holding_with_fee(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(FeeResult, Option<ContractFeeShareHolding>), Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_share_holding
        {
            Some(0) => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let holding = self.fetch_contract_fee_share_holding_add_to_operations_v0(
                    contract_id,
                    identity_id,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let fee =
                    self.calculate_fee(None, Some(drive_operations), epoch, platform_version)?;
                Ok((fee, holding))
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_share_holding_with_fee".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_share_holding_with_fee".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
