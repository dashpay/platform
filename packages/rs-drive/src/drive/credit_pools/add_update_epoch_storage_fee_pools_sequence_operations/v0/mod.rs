use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_STORAGE_FEES;
use crate::drive::credit_pools::epochs::paths::{encode_epoch_index_key, EpochProposers};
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

impl Drive {
    #[inline(always)]
    pub(super) fn add_update_epoch_storage_fee_pools_sequence_operations_v0(
        &self,
        batch: &mut GroveDbOpBatch,
        credits_per_epochs: SignedCreditsPerEpoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if credits_per_epochs.is_empty() {
            return Ok(());
        }

        let min_epoch_index = credits_per_epochs.keys().min().ok_or(Error::Drive(
            DriveError::CorruptedCodeExecution("can't find min epoch index"),
        ))?;
        let min_encoded_epoch_index = encode_epoch_index_key(min_epoch_index.to_owned())?.to_vec();

        let max_epoch_index = credits_per_epochs.keys().max().ok_or(Error::Drive(
            DriveError::CorruptedCodeExecution("can't find max epoch index"),
        ))?;
        let max_encoded_epoch_index = encode_epoch_index_key(max_epoch_index.to_owned())?.to_vec();

        let credits_per_epochs_length = credits_per_epochs.len();

        if max_epoch_index - min_epoch_index + 1 != credits_per_epochs_length as EpochIndex {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "gaps in credits per epoch are not supported",
            )));
        }

        let mut storage_fee_pool_query = Query::new();
        storage_fee_pool_query.insert_key(KEY_POOL_STORAGE_FEES.to_vec());

        let mut epochs_query = Query::new();

        epochs_query.insert_range_inclusive(min_encoded_epoch_index..=max_encoded_epoch_index);
        epochs_query.set_subquery(storage_fee_pool_query);

        let (storage_fee_pools_result, _) = self
            .grove
            .query_raw(
                &PathQuery::new_unsized(pools_vec_path(), epochs_query),
                transaction.is_some(),
                true,
                true,
                QueryResultType::QueryElementResultType,
                transaction,
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .map_err(Error::from)?;

        let storage_fee_pools = storage_fee_pools_result.to_elements();

        let mut negative_credits_from_previous_epochs: SignedCredits = 0;

        for (i, (epoch_index, credits)) in credits_per_epochs
            .into_iter()
            .sorted_by_key(|x| x.0)
            .enumerate()
        {
            let existing_storage_fee: SignedCredits = match storage_fee_pools.get(i) {
                Some(Element::SumItem(storage_fee, _)) => *storage_fee,
                None => 0,
                Some(_) => {
                    return Err(Error::Drive(DriveError::UnexpectedElementType(
                        "epoch storage pools must be sum items",
                    )))
                }
            };

            let mut credits_to_update =
                existing_storage_fee.checked_add(credits).ok_or_else(|| {
                    get_overflow_error("can't add credits to existing epoch pool storage fee")
                })?;

            // Subtract negative credits from previous epochs
            if negative_credits_from_previous_epochs != 0 {
                credits_to_update += negative_credits_from_previous_epochs;
                negative_credits_from_previous_epochs = 0;
            }

            // Epoch storage fee pool can't be negative so we keep negative amount
            // for the future epochs
            if credits_to_update < 0 {
                negative_credits_from_previous_epochs += credits_to_update;
                credits_to_update = 0;
            }

            // If we still have negative credits for the last pool it's not good
            if negative_credits_from_previous_epochs != 0 && i == credits_per_epochs_length - 1 {
                return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    "epoch storage pool went bellow zero",
                )));
            }

            batch.add_insert(
                Epoch::new(epoch_index)
                    .expect("epoch index should not overflow")
                    .get_path_vec(),
                KEY_POOL_STORAGE_FEES.to_vec(),
                Element::new_sum_item(credits_to_update),
            );
        }

        Ok(())
    }
}
