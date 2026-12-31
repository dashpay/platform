#[cfg(feature = "server")]
use crate::drive::Drive;
#[cfg(feature = "server")]
use crate::error::drive::DriveError;
#[cfg(feature = "server")]
use crate::error::Error;
#[cfg(feature = "server")]
use dpp::fee::SignedCredits;
#[cfg(feature = "server")]
use grovedb::query_result_type::QueryResultType;
#[cfg(feature = "server")]
use grovedb::{Element, PathQuery, Query, TransactionArg};

#[cfg(feature = "server")]
mod add_update_epoch_storage_fee_pools_sequence_operations;
#[cfg(any(feature = "server", feature = "verify"))]
/// Epochs module
pub mod epochs;
#[cfg(all(feature = "server", any(test, feature = "structure")))]
pub(crate) mod structure;

#[cfg(any(feature = "server", feature = "verify"))]
pub(crate) mod paths;

#[cfg(feature = "server")]
pub mod pending_epoch_refunds;

#[cfg(feature = "server")]
pub mod archive_fee_distribution_pool;
#[cfg(feature = "server")]
mod decode_archive_fee_sum_item;
#[cfg(feature = "server")]
pub mod storage_fee_distribution_pool;
#[cfg(feature = "server")]
pub mod unpaid_epoch;

/// Initialization module
#[cfg(feature = "server")]
pub mod initialization;

/// Operations module
#[cfg(feature = "server")]
pub mod operations;

#[cfg(any(feature = "server", feature = "verify"))]
pub use paths::*;

#[cfg(feature = "server")]
use platform_version::version::drive_versions::DriveVersion;

#[cfg(feature = "server")]
impl Drive {
    /// Reads every element of the sum tree at `path`, raw and in key order, as its key and the
    /// value of its sum item: the pools that keep one sum item per key (the pending epoch
    /// refunds and the lifetime storage fee pools). Any other element is corrupted state,
    /// reported as `not_a_sum_item`.
    pub(in crate::drive::credit_pools) fn fetch_sum_items(
        &self,
        path: Vec<Vec<u8>>,
        not_a_sum_item: &'static str,
        transaction: TransactionArg,
        drive_version: &DriveVersion,
    ) -> Result<Vec<(Vec<u8>, SignedCredits)>, Error> {
        let mut query = Query::new();

        query.insert_all();

        let (query_result, _) = self
            .grove
            .query_raw(
                &PathQuery::new_unsized(path, query),
                transaction.is_some(),
                true,
                true,
                QueryResultType::QueryKeyElementPairResultType,
                transaction,
                &drive_version.grove_version,
            )
            .unwrap()
            .map_err(Error::from)?;

        query_result
            .to_key_elements()
            .into_iter()
            .map(|(key, element)| match element {
                Element::SumItem(credits, _) => Ok((key, credits)),
                _ => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    not_a_sum_item,
                ))),
            })
            .collect()
    }
}

#[cfg(all(test, feature = "server"))]
mod archive_tests;

#[cfg(all(test, feature = "server"))]
mod epoch_range_tests;

#[cfg(all(test, feature = "server", feature = "verify"))]
mod epoch_proof_compat_tests;

#[cfg(feature = "server")]
#[cfg(test)]
mod tests {
    use super::*;

    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;

    mod add_update_epoch_storage_fee_pools_operations {
        use super::*;
        use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_STORAGE_FEES;
        use crate::drive::credit_pools::epochs::operations_factory::EpochOperations;
        use crate::drive::credit_pools::epochs::paths::EpochProposers;
        use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
        use crate::util::batch::GroveDbOpBatch;
        use dpp::block::epoch::{Epoch, EpochIndex};
        use dpp::fee::epoch::SignedCreditsPerEpoch;
        use dpp::fee::epoch::GENESIS_EPOCH_INDEX;
        use dpp::fee::Credits;
        use dpp::version::PlatformVersion;
        use grovedb::batch::GroveOp;

        #[test]
        fn should_do_nothing_if_credits_per_epoch_are_empty() {
            let platform_version = PlatformVersion::latest();
            let drive = setup_drive_with_initial_state_structure(None);
            let transaction = drive.grove.start_transaction();

            let credits_per_epoch = SignedCreditsPerEpoch::default();

            let mut batch = GroveDbOpBatch::new();

            drive
                .add_update_epoch_storage_fee_pools_sequence_operations(
                    &mut batch,
                    credits_per_epoch,
                    Some(&transaction),
                    platform_version,
                )
                .expect("should update epoch storage pools");

            assert_eq!(batch.len(), 0);
        }

        #[test]
        fn should_update_epoch_storage_fee_pools() {
            let drive = setup_drive_with_initial_state_structure(None);
            let transaction = drive.grove.start_transaction();

            const TO_EPOCH_INDEX: EpochIndex = 10;

            let platform_version = PlatformVersion::first();

            // Store initial epoch storage pool values
            let operations = (GENESIS_EPOCH_INDEX..TO_EPOCH_INDEX)
                .enumerate()
                .map(|(i, epoch_index)| {
                    let credits = 10 - i as Credits;

                    let epoch = Epoch::new(epoch_index).unwrap();

                    epoch.update_storage_fee_pool_operation(credits)
                })
                .collect::<Result<_, _>>()
                .expect("should add operations");

            let batch = GroveDbOpBatch::from_operations(operations);

            drive
                .grove_apply_batch(batch, false, Some(&transaction), &platform_version.drive)
                .expect("should apply batch");

            let credits_to_epochs: SignedCreditsPerEpoch = (GENESIS_EPOCH_INDEX..TO_EPOCH_INDEX)
                .enumerate()
                .map(|(credits, epoch_index)| (epoch_index, credits as SignedCredits))
                .collect();

            let mut batch = GroveDbOpBatch::new();

            drive
                .add_update_epoch_storage_fee_pools_sequence_operations(
                    &mut batch,
                    credits_to_epochs,
                    Some(&transaction),
                    platform_version,
                )
                .expect("should update epoch storage pools");

            assert_eq!(batch.len(), TO_EPOCH_INDEX as usize);

            for (i, operation) in batch.into_iter().enumerate() {
                assert_eq!(
                    operation.key.expect("expected key").get_key(),
                    KEY_POOL_STORAGE_FEES
                );

                assert_eq!(
                    operation.path.to_path(),
                    Epoch::new(i as EpochIndex).unwrap().get_path_vec()
                );

                let GroveOp::InsertOrReplaceDontCheckForBackwardsReferences {
                    element: Element::SumItem(credits, _),
                } = operation.op
                else {
                    panic!("invalid operation");
                };

                assert_eq!(credits, 10);
            }
        }

        #[test]
        fn should_subtract_negative_credits_from_future_epochs() {
            let drive = setup_drive_with_initial_state_structure(None);
            let transaction = drive.grove.start_transaction();

            let platform_version = PlatformVersion::latest();

            const TO_EPOCH_INDEX: EpochIndex = 10;

            // Store initial epoch storage pool values
            let operations = (GENESIS_EPOCH_INDEX..TO_EPOCH_INDEX)
                .enumerate()
                .map(|(i, epoch_index)| {
                    let credits = 10 - i as Credits;

                    let epoch = Epoch::new(epoch_index).unwrap();

                    epoch.update_storage_fee_pool_operation(credits)
                })
                .collect::<Result<_, _>>()
                .expect("should add operations");

            let batch = GroveDbOpBatch::from_operations(operations);

            drive
                .grove_apply_batch(batch, false, Some(&transaction), &platform_version.drive)
                .expect("should apply batch");

            let mut credits_to_epochs: SignedCreditsPerEpoch = (GENESIS_EPOCH_INDEX
                ..TO_EPOCH_INDEX)
                .enumerate()
                .map(|(credits, epoch_index)| (epoch_index, credits as SignedCredits))
                .collect();

            // Add negative credits to update
            credits_to_epochs.insert(GENESIS_EPOCH_INDEX, -15);

            let mut batch = GroveDbOpBatch::new();

            drive
                .add_update_epoch_storage_fee_pools_sequence_operations(
                    &mut batch,
                    credits_to_epochs,
                    Some(&transaction),
                    platform_version,
                )
                .expect("should update epoch storage pools");

            assert_eq!(batch.len(), TO_EPOCH_INDEX as usize);

            let updated_credits: Vec<_> = batch
                .into_iter()
                .map(|operation| {
                    let GroveOp::InsertOrReplaceDontCheckForBackwardsReferences {
                        element: Element::SumItem(credits, _),
                    } = operation.op
                    else {
                        panic!("invalid operation");
                    };

                    credits
                })
                .collect();

            let expected_credits = [0, 5, 10, 10, 10, 10, 10, 10, 10, 10];

            assert_eq!(updated_credits, expected_credits);
        }
    }
}
