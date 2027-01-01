mod v0;

use crate::drive::contract::fee_pots::types::{
    ContractFeeShareOffersQuery, ContractFeeShareSellerOffer,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads one page of the open offers of a contract's fee shares for sale, in seller id
    /// order: the offers are keyed by their sellers, and no order by price is kept. The page is
    /// empty when the contract declares no fee shares.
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
    /// * `Ok(Vec<ContractFeeShareSellerOffer>)` with the page.
    /// * `Err(Error)` when the version is unknown or not active, the limit is out of bounds, a
    ///   read fails or a stored offer is malformed.
    pub fn fetch_contract_fee_share_offers(
        &self,
        contract_id: Identifier,
        query: &ContractFeeShareOffersQuery,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<ContractFeeShareSellerOffer>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .fee_shares
            .fetch_contract_fee_share_offers
        {
            Some(0) => self.fetch_contract_fee_share_offers_v0(
                contract_id,
                query,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_contract_fee_share_offers".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_contract_fee_share_offers".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
