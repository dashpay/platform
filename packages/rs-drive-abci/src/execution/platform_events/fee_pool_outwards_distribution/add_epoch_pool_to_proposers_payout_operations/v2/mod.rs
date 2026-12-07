use crate::error::execution::ExecutionError;
use crate::error::Error;
use std::collections::BTreeMap;

use crate::execution::types::unpaid_epoch::v0::{UnpaidEpochV0Getters, UnpaidEpochV0Methods};
use crate::execution::types::unpaid_epoch::UnpaidEpoch;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::Epoch;
use dpp::block::pool_credits::StorageAndProcessingPoolCredits;
use dpp::fee::Credits;
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use drive::query::proposer_block_count_query::ProposerQueryType;
use drive::util::batch::DriveOperation::IdentityOperation;
use drive::util::batch::IdentityOperationType::AddToIdentityBalance;
use drive::util::batch::{DriveOperation, SystemOperationType};

use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Pays each epoch allocation into the masternode's owner balance. If the
    /// balance is missing, its allocation goes to the applying epoch's processing
    /// pool. Recipient splits are resolved when the owner withdraws.
    pub(super) fn add_epoch_pool_to_proposers_payout_operations_v2(
        &self,
        unpaid_epoch: &UnpaidEpoch,
        core_block_rewards: Credits,
        transaction: &Transaction,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(StorageAndProcessingPoolCredits, BTreeMap<Identifier, u64>), Error> {
        let mut drive_operations = vec![];
        let unpaid_epoch_tree = Epoch::new(unpaid_epoch.epoch_index())?;

        let storage_and_processing_fees = self
            .drive
            .get_epoch_total_credits_for_distribution(
                &unpaid_epoch_tree,
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)?;

        let total_payouts = storage_and_processing_fees
            .total_credits
            .checked_add(core_block_rewards)
            .ok_or_else(|| {
                Error::Execution(ExecutionError::Overflow("overflow when adding reward fees"))
            })?;

        let mut remaining_payouts = total_payouts;
        let mut unallocated_payouts: Credits = 0;

        // Calculate block count
        let unpaid_epoch_block_count = unpaid_epoch.block_count()?;

        let proposers = self
            .drive
            .fetch_epoch_proposers(
                &unpaid_epoch_tree,
                ProposerQueryType::ByRange(None, None),
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)?;

        let proposers_len = proposers.len();

        tracing::trace!(
            unpaid_block_count = unpaid_epoch_block_count,
            unpaid_epoch_index = unpaid_epoch.epoch_index(),
            core_block_rewards,
            total_payouts,
            "Pay {total_payouts} credits to {proposers_len} proposers for {} proposed blocks in epoch {}, decomposed as {}",
            unpaid_epoch_block_count,
            unpaid_epoch.epoch_index(),
            storage_and_processing_fees
        );

        for (i, (proposer_tx_hash, proposed_block_count)) in proposers.iter().enumerate() {
            let total_masternode_payout = total_payouts
                .checked_mul(*proposed_block_count)
                .and_then(|r| r.checked_div(unpaid_epoch_block_count))
                .ok_or(Error::Execution(ExecutionError::Overflow(
                    "overflow when getting masternode reward division",
                )))?;

            remaining_payouts = remaining_payouts
                .checked_sub(total_masternode_payout)
                .ok_or(Error::Execution(ExecutionError::Overflow(
                    "overflow when subtracting for the remaining fees",
                )))?;

            let proposer_payout = if i + 1 == proposers_len {
                total_masternode_payout
                    .checked_add(remaining_payouts)
                    .ok_or(ExecutionError::Overflow(
                        "overflow when adding the final payout remainder",
                    ))?
            } else {
                total_masternode_payout
            };

            if self
                .drive
                .fetch_identity_balance(
                    proposer_tx_hash.to_buffer(),
                    Some(transaction),
                    platform_version,
                )?
                .is_some()
            {
                drive_operations.push(IdentityOperation(AddToIdentityBalance {
                    identity_id: proposer_tx_hash.to_buffer(),
                    added_balance: proposer_payout,
                }));
            } else {
                unallocated_payouts =
                    unallocated_payouts
                        .checked_add(proposer_payout)
                        .ok_or(Error::Execution(ExecutionError::Overflow(
                            "overflow when accumulating unallocated proposer payouts",
                        )))?;
            }
        }

        if unallocated_payouts > 0 {
            drive_operations.push(DriveOperation::SystemOperation(
                SystemOperationType::AddToCurrentEpochProcessingPool {
                    amount: unallocated_payouts,
                },
            ));
        }
        batch.extend(drive_operations);

        Ok((storage_and_processing_fees, proposers.into_iter().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::types::unpaid_epoch::v0::UnpaidEpochV0;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::fee_pools::create_test_masternode_share_identities_and_documents;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::identity::accessors::IdentityGettersV0;
    use drive::drive::credit_pools::epochs::operations_factory::EpochOperations;
    use drive::util::batch::grovedb_op_batch::{GroveDbOpBatch, GroveDbOpBatchV0Methods};
    use drive::util::test_helpers::test_utils::identities::{
        create_test_identities_with_rng, create_test_identity,
        increment_in_epoch_each_proposers_block_count,
    };
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    fn unpaid_epoch_with_proposers(
        platform: &Platform<MockCoreRPCLike>,
        proposers: &Vec<[u8; 32]>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> UnpaidEpoch {
        let epoch = Epoch::new(1).unwrap();
        let mut batch = GroveDbOpBatch::new();
        epoch.add_init_current_operations(
            platform_version
                .fee_version
                .uses_version_fee_multiplier_permille
                .unwrap(),
            1,
            1,
            1,
            platform_version.protocol_version,
            &mut batch,
        );
        batch.push(epoch.update_processing_fee_pool_operation(101).unwrap());
        platform
            .drive
            .grove_apply_batch(batch, false, Some(transaction), &platform_version.drive)
            .unwrap();
        increment_in_epoch_each_proposers_block_count(
            &platform.drive,
            &epoch,
            proposers,
            Some(transaction),
            platform_version,
        );
        UnpaidEpochV0 {
            epoch_index: epoch.index,
            start_block_height: 1,
            next_epoch_start_block_height: 1 + proposers.len() as u64,
            ..Default::default()
        }
        .into()
    }

    #[test]
    fn should_pay_the_full_epoch_reward_to_the_owner_from_protocol_version_16() {
        let previous = PlatformVersion::get(15).unwrap();
        let latest = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(previous.protocol_version)
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let tx = platform.drive.grove.start_transaction();
        let owner = [1; 32];
        let proposers = vec![owner];
        let epoch = unpaid_epoch_with_proposers(&platform, &proposers, &tx, previous);
        create_test_identity(&platform.drive, owner, Some(0), Some(&tx), previous).unwrap();
        let contract = platform.create_mn_shares_contract(Some(&tx), previous);
        let shares = create_test_masternode_share_identities_and_documents(
            &platform.drive,
            &contract,
            &proposers,
            Some(11),
            Some(&tx),
            previous,
        );
        let [(recipient, _)] = shares.as_slice() else {
            panic!("expected one historical reward share");
        };
        for (version, expected) in [
            (
                previous,
                vec![(recipient.id().to_buffer(), 50), (owner, 51)],
            ),
            (latest, vec![(owner, 101)]),
        ] {
            let mut batch = vec![];
            platform
                .add_epoch_pool_to_proposers_payout_operations(&epoch, 0, &tx, &mut batch, version)
                .unwrap();
            let allocations = batch
                .into_iter()
                .map(|operation| match operation {
                    IdentityOperation(AddToIdentityBalance {
                        identity_id,
                        added_balance,
                    }) => (identity_id, added_balance),
                    other => panic!("unexpected payout operation {other:?}"),
                })
                .collect::<Vec<_>>();
            assert_eq!(allocations, expected);
        }
    }

    #[test]
    fn should_return_a_missing_proposers_allocation_and_assign_the_remainder_to_the_last_proposer()
    {
        let version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let proposers = vec![[1; 32], [2; 32], [3; 32]];
        for (missing, expected_allocations, expected_return) in [
            (0, [(proposers[1], 33), (proposers[2], 35)], 33),
            (2, [(proposers[0], 33), (proposers[1], 33)], 35),
        ] {
            let tx = platform.drive.grove.start_transaction();
            let epoch = unpaid_epoch_with_proposers(&platform, &proposers, &tx, version);
            let present_proposers = proposers
                .iter()
                .copied()
                .enumerate()
                .filter_map(|(index, proposer)| (index != missing).then_some(proposer));
            create_test_identities_with_rng(
                &platform.drive,
                present_proposers,
                &mut StdRng::seed_from_u64(42),
                Some(&tx),
                version,
            )
            .unwrap();
            let mut batch = vec![];
            platform
                .add_epoch_pool_to_proposers_payout_operations(&epoch, 0, &tx, &mut batch, version)
                .unwrap();
            let [IdentityOperation(AddToIdentityBalance {
                identity_id: first,
                added_balance: first_amount,
            }), IdentityOperation(AddToIdentityBalance {
                identity_id: second,
                added_balance: second_amount,
            }), DriveOperation::SystemOperation(
                SystemOperationType::AddToCurrentEpochProcessingPool { amount },
            )] = batch.as_slice()
            else {
                panic!("expected two owner credits and a processing pool credit, got {batch:?}");
            };
            assert_eq!(
                [(*first, *first_amount), (*second, *second_amount)],
                expected_allocations
            );
            assert_eq!(*amount, expected_return);
            assert_eq!(first_amount + second_amount + amount, 101);
        }
    }
}
