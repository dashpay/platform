mod v0;

use crate::drive::smart_contracts::smart_contract_dispatch;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Takes every credit away from a contract that is being wiped, and queues the contract for
    /// what it stored to be removed ([`Self::clean_wiped_contract_operations`]).
    ///
    /// # Returns
    /// The credits it held, which the caller must book somewhere else.
    pub fn take_credits_of_wiped_contract(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        smart_contract_dispatch!(
            platform_version,
            wipe,
            "take_credits_of_wiped_contract",
            self.take_credits_of_wiped_contract_v0(contract_id, transaction, platform_version)
        )
    }

    /// The wiped contracts that still have something to remove.
    pub fn fetch_contracts_to_clean(
        &self,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        smart_contract_dispatch!(
            platform_version,
            wipe,
            "fetch_contracts_to_clean",
            self.fetch_contracts_to_clean_v0(limit, transaction, platform_version)
        )
    }

    /// Takes a wiped contract out of the queue though something of it is left, which nothing can
    /// reach. What its buckets still show stays balanced.
    pub fn stop_cleaning_wiped_contract(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        smart_contract_dispatch!(
            platform_version,
            wipe,
            "stop_cleaning_wiped_contract",
            self.stop_cleaning_wiped_contract_v0(contract_id, transaction, platform_version)
        )
    }

    /// Deletes up to `limit` elements a wiped contract stored: its buckets, its scheduled calls,
    /// its receipts, its documents, and what anybody holds of the tokens it issued. What is left
    /// says where the next call goes on. When nothing is left, the contract leaves the queue. Its
    /// code and its versions stay.
    pub(crate) fn clean_wiped_contract_operations(
        &self,
        contract_id: Identifier,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            wipe,
            "clean_wiped_contract_operations",
            self.clean_wiped_contract_operations_v0(
                contract_id,
                limit,
                transaction,
                platform_version,
            )
        )
    }
}
