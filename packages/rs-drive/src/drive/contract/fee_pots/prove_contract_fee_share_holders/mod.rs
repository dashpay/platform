mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareHoldersQuery;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Proves one page of the holders of a contract's fee shares.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `query`: The cursor and the limit.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Vec<u8>)` with the proof.
    /// * `Err(Error)` when the version is unknown or not active, the limit is out of bounds, or
    ///   proving fails.
    pub fn prove_contract_fee_share_holders(
        &self,
        contract_id: Identifier,
        query: &ContractFeeShareHoldersQuery,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .prove_contract_fee_share_holders
        {
            Some(0) => self.prove_contract_fee_share_holders_v0(
                contract_id,
                query,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_contract_fee_share_holders".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "prove_contract_fee_share_holders".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
