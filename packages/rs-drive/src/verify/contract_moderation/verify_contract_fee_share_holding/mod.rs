mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareHolding;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl Drive {
    /// Verifies the proof of one identity's holding of a contract's fee shares: the holding,
    /// or that the identity holds none.
    ///
    /// The proof says nothing about the contract: an identity holds nothing in a contract
    /// that declares no fee shares, and in one that does not exist.
    ///
    /// # Parameters
    ///
    /// * `proof`: The proof.
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `identity_id`: The holder.
    /// * `verify_subset_of_proof`: Whether the proof may prove more than this holding, as the
    ///   proof of the execution of a claim does.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((RootHash, Option<ContractFeeShareHolding>))` with the root hash and the holding,
    ///   `None` when the proof shows the identity holds none.
    /// * `Err(Error)` when the version is unknown or not active, or the proof is not one of
    ///   this holding.
    pub fn verify_contract_fee_share_holding(
        proof: &[u8],
        contract_id: Identifier,
        identity_id: Identifier,
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<ContractFeeShareHolding>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract_moderation
            .verify_contract_fee_share_holding
        {
            Some(0) => Self::verify_contract_fee_share_holding_v0(
                proof,
                contract_id,
                identity_id,
                verify_subset_of_proof,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_contract_fee_share_holding".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_contract_fee_share_holding".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
