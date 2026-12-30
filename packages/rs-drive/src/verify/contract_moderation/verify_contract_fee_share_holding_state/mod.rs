mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareHoldingState;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl Drive {
    /// Verifies the proof of everything that says what one identity's holding of a contract's fee
    /// shares is owed: the holding, the contract's owner fee pot and what the shareholders were
    /// paid out of it, built by
    /// `Drive::prove_contract_fee_share_holding_state`.
    ///
    /// The proof tells a contract that declares no fee shares (nothing was ever paid out, not
    /// even 0) from one the identity holds nothing of. It does not tell the first from a
    /// contract that does not exist, which the node refuses to answer for.
    ///
    /// # Parameters
    ///
    /// * `proof`: The proof.
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `identity_id`: The identity.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((RootHash, ContractFeeShareHoldingState))` with the root hash and the state.
    /// * `Err(Error)` when the version is unknown or not active, or the proof is not one of this
    ///   identity's holding of this contract's fee shares.
    pub fn verify_contract_fee_share_holding_state(
        proof: &[u8],
        contract_id: Identifier,
        identity_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, ContractFeeShareHoldingState), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract_moderation
            .verify_contract_fee_share_holding_state
        {
            Some(0) => Self::verify_contract_fee_share_holding_state_v0(
                proof,
                contract_id,
                identity_id,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_contract_fee_share_holding_state".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_contract_fee_share_holding_state".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
