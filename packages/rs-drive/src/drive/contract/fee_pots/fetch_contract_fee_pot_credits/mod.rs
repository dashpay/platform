mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::balances::credits::Credits;
use dpp::block::epoch::Epoch;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the credits in one of a contract's fee pots, and nothing else: not the pot's last
    /// claim, which [`Drive::fetch_contract_fee_pot`] reads with them. 0 for a pot nothing was
    /// paid into yet.
    ///
    /// The claim of a holding of a contract's fee shares reads the owner pot this way: the
    /// once-per-epoch rule does not apply to it, so it has no use for the last claim.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the pot belongs to.
    /// * `pot`: The pot.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Credits)` with the credits in the pot.
    /// * `Err(Error)` when the version is unknown or not active, or the read fails.
    pub fn fetch_contract_fee_pot_credits(
        &self,
        contract_id: Identifier,
        pot: ContractFeePot,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_pot_credits
        {
            Some(0) => self.fetch_contract_fee_pot_credits_add_to_operations_v0(
                contract_id,
                pot,
                transaction,
                &mut vec![],
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_pot_credits".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_pot_credits".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// [`Drive::fetch_contract_fee_pot_credits`] with the fee of the read, so that consensus
    /// validation can bill it.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the pot belongs to.
    /// * `pot`: The pot.
    /// * `epoch`: The epoch the fee is priced for.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((FeeResult, Credits))` with the fee and the credits in the pot.
    /// * `Err(Error)` when the version is unknown or not active, or the read fails.
    pub fn fetch_contract_fee_pot_credits_with_fee(
        &self,
        contract_id: Identifier,
        pot: ContractFeePot,
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(FeeResult, Credits), Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_pot_credits
        {
            Some(0) => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let credits = self.fetch_contract_fee_pot_credits_add_to_operations_v0(
                    contract_id,
                    pot,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let fee =
                    self.calculate_fee(None, Some(drive_operations), epoch, platform_version)?;
                Ok((fee, credits))
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_pot_credits_with_fee".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_pot_credits_with_fee".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
