use crate::drive::{Drive, RootTree};
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::balances::total_credits_balance::TotalCreditsBalance;
use dpp::version::drive_versions::DriveVersion;
use grovedb::TransactionArg;
use grovedb_path::SubtreePath;

impl Drive {
    /// Version 2 plus the credits contracts with code hold, whose root tree exists from
    /// protocol version 17.
    #[inline(always)]
    pub(super) fn calculate_total_credits_balance_v3(
        &self,
        transaction: TransactionArg,
        drive_version: &DriveVersion,
    ) -> Result<TotalCreditsBalance, Error> {
        let total_in_smart_contracts = self.grove_get_sum_tree_total_value(
            SubtreePath::empty(),
            Into::<&[u8; 1]>::into(RootTree::SmartContracts),
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            drive_version,
        )?;
        Ok(TotalCreditsBalance {
            total_in_smart_contracts,
            ..self.calculate_total_credits_balance_v2(transaction, drive_version)?
        })
    }
}
