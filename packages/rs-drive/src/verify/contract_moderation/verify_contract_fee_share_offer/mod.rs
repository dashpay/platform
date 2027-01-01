mod v0;

use crate::drive::contract::fee_pots::types::ContractFeeShareOffer;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl Drive {
    /// Verifies the proof of one identity's offer of a contract's fee shares for sale: the
    /// offer, or that the identity offers none.
    ///
    /// The proof says nothing about the contract: an identity offers nothing in a contract
    /// that declares no fee shares, and in one that does not exist.
    ///
    /// # Parameters
    ///
    /// * `proof`: The proof.
    /// * `contract_id`: The contract the fee shares belong to.
    /// * `seller_id`: The identity whose offer is read.
    /// * `verify_subset_of_proof`: Whether the proof may prove more than this offer, as the
    ///   proof of the execution of a fee share transition does.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok((RootHash, Option<ContractFeeShareOffer>))` with the root hash and the offer,
    ///   `None` when the proof shows the identity offers none.
    /// * `Err(Error)` when the version is unknown or not active, the proof's envelope is not
    ///   supported, or the proof is not one of this offer.
    pub fn verify_contract_fee_share_offer(
        proof: &[u8],
        contract_id: Identifier,
        seller_id: Identifier,
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<ContractFeeShareOffer>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract_moderation
            .verify_contract_fee_share_offer
        {
            Some(0) => Self::verify_contract_fee_share_offer_v0(
                proof,
                contract_id,
                seller_id,
                verify_subset_of_proof,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_contract_fee_share_offer".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_contract_fee_share_offer".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
