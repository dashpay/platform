mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::block::epoch::Epoch;
use dpp::data_contract::config::fee_shares::FeeSharesPaidOut;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads what the shareholders of a contract were ever paid out of its owner fee pot:
    /// `None` when the contract declares no fee shares, 0 until the first claim. It is 128
    /// bits wide: the same credits come back into the pot as fees, so over a contract's life
    /// it passes what credits hold.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Option<FeeSharesPaidOut>)` with the credits paid out, if the contract has fee
    ///   shares.
    /// * `Err(Error)` when the version is unknown or not active, a read fails or the stored
    ///   value is malformed.
    pub fn fetch_contract_fee_shares_paid_out(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<FeeSharesPaidOut>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_shares_paid_out
        {
            Some(0) => self.fetch_contract_fee_shares_paid_out_add_to_operations_v0(
                contract_id,
                transaction,
                &mut vec![],
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_shares_paid_out".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_shares_paid_out".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// [`Drive::fetch_contract_fee_shares_paid_out`] with the fee of the read, so that
    /// consensus validation can bill it.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract.
    /// * `epoch`: The epoch the fee is priced for.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((FeeResult, Option<FeeSharesPaidOut>))` with the fee and the credits paid out, if
    ///   the contract has fee shares.
    /// * `Err(Error)` when the version is unknown or not active, a read fails or the stored
    ///   value is malformed.
    pub fn fetch_contract_fee_shares_paid_out_with_fee(
        &self,
        contract_id: Identifier,
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(FeeResult, Option<FeeSharesPaidOut>), Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_shares_paid_out
        {
            Some(0) => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let paid_out = self.fetch_contract_fee_shares_paid_out_add_to_operations_v0(
                    contract_id,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let fee =
                    self.calculate_fee(None, Some(drive_operations), epoch, platform_version)?;
                Ok((fee, paid_out))
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_shares_paid_out_with_fee".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_shares_paid_out_with_fee".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
