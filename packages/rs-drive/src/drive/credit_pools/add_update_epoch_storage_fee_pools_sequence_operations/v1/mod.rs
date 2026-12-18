use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_STORAGE_FEES;
use crate::drive::credit_pools::epochs::paths::{
    decode_epoch_index_key, encode_epoch_index_key, epoch_key_from_path, EpochProposers,
};
use crate::drive::credit_pools::pools_vec_path;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::get_overflow_error;
use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use crate::util::batch::GroveDbOpBatch;
use dpp::block::epoch::{Epoch, EpochIndex};
use dpp::fee::epoch::SignedCreditsPerEpoch;
use dpp::fee::SignedCredits;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, PathQuery, Query, TransactionArg};
use itertools::Itertools;
use std::collections::BTreeMap;

impl Drive {
    #[inline(always)]
    pub(super) fn add_update_epoch_storage_fee_pools_sequence_operations_v1(
        &self,
        batch: &mut GroveDbOpBatch,
        credits_per_epochs: SignedCreditsPerEpoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let Some((&first, &last)) = credits_per_epochs
            .keys()
            .min()
            .zip(credits_per_epochs.keys().max())
        else {
            return Ok(());
        };
        if usize::from(last - first) + 1 != credits_per_epochs.len() {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "gaps in credits per epoch are not supported",
            )));
        }

        let mut epochs = Query::new();
        epochs.insert_range_inclusive(
            encode_epoch_index_key(first)?.to_vec()..=encode_epoch_index_key(last)?.to_vec(),
        );
        epochs.set_subquery(Query::new_single_key(KEY_POOL_STORAGE_FEES.to_vec()));
        let (rows, _) = self.grove_get_raw_path_query(
            &PathQuery::new_unsized(pools_vec_path(), epochs),
            transaction,
            QueryResultType::QueryPathKeyElementTrioResultType,
            &mut vec![],
            &platform_version.drive,
        )?;

        let mut existing_by_epoch = BTreeMap::<EpochIndex, SignedCredits>::new();
        for (path, key, element) in rows.to_path_key_elements() {
            let Some(epoch_key) = epoch_key_from_path(&path) else {
                continue;
            };
            if key != KEY_POOL_STORAGE_FEES {
                continue;
            }
            let Element::SumItem(balance, _) = element else {
                return Err(Error::Drive(DriveError::UnexpectedElementType(
                    "epoch storage pools must be sum items",
                )));
            };
            existing_by_epoch.insert(decode_epoch_index_key(epoch_key)?, balance);
        }

        let mut carry = 0;
        for (epoch_index, credits) in credits_per_epochs
            .into_iter()
            .sorted_by_key(|(index, _)| *index)
        {
            let existing = existing_by_epoch.get(&epoch_index).copied().unwrap_or(0);
            let balance = existing
                .checked_add(credits)
                .and_then(|sum| sum.checked_add(carry))
                .ok_or_else(|| {
                    get_overflow_error("can't add credits to existing epoch pool storage fee")
                })?;
            // Apply any deficit to the following pool.
            carry = balance.min(0);
            if carry != 0 && epoch_index == last {
                return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    "epoch storage pool went below zero",
                )));
            }
            batch.add_insert(
                Epoch::new(epoch_index)?.get_path_vec(),
                KEY_POOL_STORAGE_FEES.to_vec(),
                Element::new_sum_item(balance.max(0)),
            );
        }
        Ok(())
    }
}
