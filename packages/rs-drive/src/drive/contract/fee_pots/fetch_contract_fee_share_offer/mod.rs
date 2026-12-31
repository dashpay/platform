mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareOffer;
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
    /// Reads one identity's offer of a contract's fee shares for sale: `None` when the
    /// identity offers none, and when the contract declares no fee shares.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract.
    /// * `seller_id`: The identity whose offer is read.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Option<ContractFeeShareOffer>)` with the offer, if any.
    /// * `Err(Error)` when the version is unknown or not active, a read fails or the stored
    ///   offer is malformed.
    pub fn fetch_contract_fee_share_offer(
        &self,
        contract_id: Identifier,
        seller_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractFeeShareOffer>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_share_offer
        {
            Some(0) => self.fetch_contract_fee_share_offer_add_to_operations_v0(
                contract_id,
                seller_id,
                transaction,
                &mut vec![],
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_share_offer".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_share_offer".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// [`Drive::fetch_contract_fee_share_offer`] with the fee of the read, so that consensus
    /// validation can bill it.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract.
    /// * `seller_id`: The identity whose offer is read.
    /// * `epoch`: The epoch the fee is priced for.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((FeeResult, Option<ContractFeeShareOffer>))` with the fee and the offer, if any.
    /// * `Err(Error)` when the version is unknown or not active, a read fails or the stored
    ///   offer is malformed.
    pub fn fetch_contract_fee_share_offer_with_fee(
        &self,
        contract_id: Identifier,
        seller_id: Identifier,
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(FeeResult, Option<ContractFeeShareOffer>), Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_share_offer
        {
            Some(0) => {
                let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
                let offer = self.fetch_contract_fee_share_offer_add_to_operations_v0(
                    contract_id,
                    seller_id,
                    transaction,
                    &mut drive_operations,
                    platform_version,
                )?;
                let fee =
                    self.calculate_fee(None, Some(drive_operations), epoch, platform_version)?;
                Ok((fee, offer))
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_share_offer_with_fee".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_share_offer_with_fee".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
