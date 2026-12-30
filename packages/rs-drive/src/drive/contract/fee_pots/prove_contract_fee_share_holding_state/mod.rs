mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Proves everything that says what one identity's holding of a contract's fee shares is
    /// owed: the holding, the contract's owner fee pot and what the shareholders were paid out
    /// of it, each present or absent.
    ///
    /// # Parameters
    ///
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `identity_id`: The identity.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Vec<u8>)` with the proof.
    /// * `Err(Error)` when the version is unknown or not active, or proving fails.
    pub fn prove_contract_fee_share_holding_state(
        &self,
        contract_id: Identifier,
        identity_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .prove_contract_fee_share_holding_state
        {
            Some(0) => self.prove_contract_fee_share_holding_state_v0(
                contract_id,
                identity_id,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_contract_fee_share_holding_state".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "prove_contract_fee_share_holding_state".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
