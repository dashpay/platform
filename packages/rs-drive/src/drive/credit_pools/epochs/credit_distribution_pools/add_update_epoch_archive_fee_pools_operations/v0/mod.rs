use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_ARCHIVE_FEES;
use crate::drive::credit_pools::epochs::paths::EpochProposers;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::get_overflow_error;
use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use crate::util::batch::GroveDbOpBatch;
use dpp::balances::credits::Creditable;
use dpp::block::epoch::Epoch;
use dpp::fee::epoch::SignedCreditsPerEpoch;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};
use itertools::Itertools;

impl Drive {
    #[inline(always)]
    pub(super) fn add_update_epoch_archive_fee_pools_operations_v0(
        &self,
        batch: &mut GroveDbOpBatch,
        shares: SignedCreditsPerEpoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let Some((&first, &last)) = shares.keys().min().zip(shares.keys().max()) else {
            return Ok(());
        };
        let existing =
            self.fetch_epoch_archive_fee_items(first, last, transaction, platform_version)?;
        let mut inserts = Vec::with_capacity(shares.len());
        for (index, share) in shares.into_iter().sorted_by_key(|(index, _)| *index) {
            if share == 0 {
                continue;
            }
            let share = Credits::try_from(share).map_err(|_| {
                Error::Drive(DriveError::CorruptedCodeExecution(
                    "archive fee share cannot be negative",
                ))
            })?;
            let balance = existing
                .get(&index)
                .copied()
                .unwrap_or_default()
                .checked_add(share)
                .ok_or_else(|| get_overflow_error("overflow adding archive fees to epoch"))?;
            inserts.push((
                Epoch::new(index)?.get_path_vec(),
                Element::new_sum_item(balance.to_signed()?),
            ));
        }
        for (path, element) in inserts {
            batch.add_insert(path, KEY_POOL_ARCHIVE_FEES.to_vec(), element);
        }
        Ok(())
    }
}
