mod v0;

use crate::drive::contract::fee_pots::types::{
    ContractFeeShareHolder, ContractFeeShareHoldersQuery,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl Drive {
    /// Verifies the proof of one page of the holders of a contract's fee shares, built by
    /// `Drive::prove_contract_fee_share_holders` for the same query.
    ///
    /// The page is complete: the proof covers every key after the cursor up to the last holder of
    /// a full page, or up to the end when the page is shorter than the limit, so a holder left
    /// out does not verify.
    ///
    /// # Parameters
    ///
    /// * `proof`: The proof.
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `query`: The cursor and the limit.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((RootHash, Vec<ContractFeeShareHolder>))` with the root hash and the page.
    /// * `Err(Error)` when the version is unknown or not active, the limit is out of bounds, or
    ///   the proof is not one of this page.
    pub fn verify_contract_fee_share_holders(
        proof: &[u8],
        contract_id: Identifier,
        query: &ContractFeeShareHoldersQuery,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<ContractFeeShareHolder>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract_moderation
            .verify_contract_fee_share_holders
        {
            Some(0) => Self::verify_contract_fee_share_holders_v0(
                proof,
                contract_id,
                query,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_contract_fee_share_holders".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_contract_fee_share_holders".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
