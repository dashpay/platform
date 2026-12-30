mod v0;

use crate::drive::contract::fee_pots::types::{
    ContractFeeShareOffersQuery, ContractFeeShareSellerOffer,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;

impl Drive {
    /// Verifies the proof of one page of the open offers of a contract's fee shares for sale,
    /// built by `Drive::prove_contract_fee_share_offers` for the same query.
    ///
    /// The page is complete: the proof covers every key after the cursor up to the last seller
    /// of a full page, or up to the end when the page is shorter than the limit, so an offer
    /// left out does not verify. It is in seller id order, the order the offers are stored in:
    /// nothing here sorts by price.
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
    /// * `Ok((RootHash, Vec<ContractFeeShareSellerOffer>))` with the root hash and the page.
    /// * `Err(Error)` when the version is unknown or not active, the limit is out of bounds, or
    ///   the proof is not one of this page.
    pub fn verify_contract_fee_share_offers(
        proof: &[u8],
        contract_id: Identifier,
        query: &ContractFeeShareOffersQuery,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<ContractFeeShareSellerOffer>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract_moderation
            .verify_contract_fee_share_offers
        {
            Some(0) => Self::verify_contract_fee_share_offers_v0(
                proof,
                contract_id,
                query,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_contract_fee_share_offers".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_contract_fee_share_offers".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
