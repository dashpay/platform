use super::*;
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0Setters;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::block::epoch::MAX_EPOCH;
use dpp::block::finalized_epoch_info::v0::FinalizedEpochInfoV0;
use dpp::block::finalized_epoch_info::v1::FinalizedEpochInfoV1;
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::core_subsidy::epoch_core_reward_credits_for_distribution::epoch_core_reward_credits_for_distribution;
use dpp::core_subsidy::NetworkCoreSubsidy;
use dpp::fee::epoch::distribution::distribute_storage_fee_to_epochs_collection;
use dpp::fee::epoch::{CreditsPerEpoch, SignedCreditsPerEpoch};
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::ProtocolError;
use drive::drive::credit_pools::epochs::epoch_key_constants::{
    KEY_POOL_ARCHIVE_FEES, KEY_POOL_STORAGE_FEES,
};
use drive::drive::credit_pools::epochs::paths::EpochProposers;
use drive::drive::credit_pools::operations::{
    add_update_archive_fee_distribution_pool_operation,
    update_storage_fee_distribution_pool_operation, update_unpaid_epoch_index_operation,
};
use drive::error::Error as DriveError;
use drive::grovedb::{self, Element};
use drive::util::batch::{IdentityOperationType, SystemOperationType};
use drive::util::test_helpers::test_utils::identities::create_test_identity;
use rand::{rngs::StdRng, Rng, SeedableRng};

mod pv16_refunds;

struct Chain {
    version: &'static PlatformVersion,
    platform: TempPlatform<MockCoreRPCLike>,
    proposer: [u8; 32],
    height: u64,
    previous_time: Option<u64>,
}

impl Chain {
    fn new(epochs_per_era: u16) -> Self {
        Self::at_version(epochs_per_era, PlatformVersion::latest())
    }

    fn at_version(epochs_per_era: u16, version: &'static PlatformVersion) -> Self {
        let mut config = PlatformConfig::default();
        config.execution.verify_sum_trees = true;
        config.drive.epochs_per_era = epochs_per_era;
        let platform = TestPlatformBuilder::new()
            .with_config(config)
            .with_initial_protocol_version(version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state_with_activation_info(0, 1);
        platform.create_mn_shares_contract(None, version);
        let proposer =
            create_test_masternode_identities(&platform.drive, 1, Some(56), None, version)[0];
        Self {
            version,
            platform,
            proposer,
            height: 0,
            previous_time: None,
        }
    }

    fn block(&mut self, epoch: u16, fees: BlockFeesV0) -> ProcessedBlockFeesOutcome {
        self.block_with_payment(epoch, |drive, tx, version| {
            // Synthetic fees have no payer. Account for their net inflow exactly once,
            // independently of the pools the real block-end batch will update.
            let inflow = fees.processing_fee + fees.storage_fee + fees.archive_fee
                - fees.refunds_per_epoch.values().sum::<u64>();
            drive
                .add_to_system_credits(inflow, Some(tx), version)
                .unwrap();
            fees
        })
    }

    fn block_with_payment(
        &mut self,
        epoch: u16,
        pay: impl FnOnce(&Drive, &Transaction, &PlatformVersion) -> BlockFeesV0,
    ) -> ProcessedBlockFeesOutcome {
        let version = self.version;
        self.height += 1;
        let (block, _, mut context) = helpers::block_execution_context(
            &self.platform,
            0,
            epoch,
            self.height,
            self.previous_time,
            self.proposer,
        );
        context.set_block_platform_state((**self.platform.state.load()).clone());
        let drive = &self.platform.drive;
        let tx = drive.grove.start_transaction();
        let fees = pay(drive, &tx, version);
        let outcome = self
            .platform
            .process_block_fees_and_validate_sum_trees(&context, fees.into(), &tx, version)
            .unwrap();
        drive.commit_transaction(tx, &version.drive).unwrap();
        self.previous_time = Some(block.block_time_ms);
        assert!(drive
            .calculate_total_credits_balance(None, &version.drive)
            .unwrap()
            .ok()
            .unwrap());
        assert_eq!(self.aggregate(), outcome.fees_in_pools.archive_fees);
        outcome
    }

    fn aggregate(&self) -> Credits {
        self.platform
            .drive
            .get_archive_fees_from_distribution_pool(None, self.version)
            .unwrap()
    }

    fn items(&self) -> BTreeMap<u16, Credits> {
        self.platform
            .drive
            .fetch_epoch_archive_fee_items(0, MAX_EPOCH, None, self.version)
            .unwrap()
    }

    fn finalized(&self, epoch: u16) -> FinalizedEpochInfoV1 {
        let mut summaries: BTreeMap<_, _> = self
            .platform
            .drive
            .get_finalized_epoch_infos(epoch, true, epoch, true, 1, None, self.version)
            .unwrap();
        let FinalizedEpochInfo::V1(summary) = summaries.remove(&epoch).unwrap() else {
            panic!("expected archive totals");
        };
        summary
    }

    fn balance(&self) -> Credits {
        self.platform
            .drive
            .fetch_identity_balance(self.proposer, None, self.version)
            .unwrap()
            .unwrap()
    }
}

fn fees(archive_fee: Credits) -> BlockFeesV0 {
    BlockFeesV0 {
        archive_fee,
        processing_fee: 1_000,
        storage_fee: 10_000_000,
        ..Default::default()
    }
}

fn reference_distribution(
    amount: Credits,
    epoch: u16,
    era: u16,
) -> (BTreeMap<u16, Credits>, Credits) {
    let mut shares = SignedCreditsPerEpoch::default();
    let left =
        distribute_storage_fee_to_epochs_collection(&mut shares, amount, epoch, era).unwrap();
    (
        shares
            .into_iter()
            .filter(|(_, amount)| *amount > 0)
            .map(|(key, amount)| (key, amount as u64))
            .collect(),
        left,
    )
}

#[test]
fn should_collect_fees_beyond_the_initialized_epoch_horizon() {
    let mut chain = Chain::new(20);
    chain.block(0, fees(10_000_000));
    let outcome = chain.block(
        1001,
        BlockFeesV0 {
            processing_fee: 123,
            storage_fee: 400,
            lifetime_storage_fees: BTreeMap::from([(5, 300)]),
            archive_fee: 42,
            ..Default::default()
        },
    );
    let (_, leftover) = reference_distribution(10_000_000, 1001, 20);
    assert_eq!(outcome.fees_in_pools.processing_fees, 123);
    assert_eq!(outcome.fees_in_pools.storage_fees, leftover + 100);
    assert_eq!(chain.aggregate(), leftover + 42);
    assert_eq!(
        chain
            .platform
            .drive
            .fetch_lifetime_storage_fee_pools(None, PlatformVersion::latest())
            .unwrap()[&1001][&5],
        300
    );
}

#[test]
fn should_reject_a_missing_epoch_tree_outside_an_epoch_change() {
    let chain = Chain::new(20);
    let result = chain
        .platform
        .add_distribute_block_fees_into_pools_operations(
            &Epoch::new(1001).unwrap(),
            &fees(42).into(),
            None,
            None,
            None,
            &mut vec![],
            PlatformVersion::latest(),
        );
    assert!(
        matches!(result, Err(Error::Drive(DriveError::GroveDB(inner)))
        if matches!(inner.as_ref(), grovedb::Error::PathParentLayerNotFound(_)))
    );
}

#[test]
fn should_pay_an_epoch_beyond_the_genesis_window_after_an_empty_spread() {
    // At 1000 the tree already exists. At 1001 it is still in the batch.
    for epoch in [1000, 1001] {
        let mut chain = Chain::new(20);
        chain.block(0, BlockFeesV0::default());
        chain.block(epoch, BlockFeesV0::default());
        let payout = chain
            .block(epoch + 1, BlockFeesV0::default())
            .payouts
            .unwrap();
        assert_eq!(payout.paid_epoch_index, epoch);
        assert_eq!(chain.finalized(epoch).total_distributed_storage_fees, 0);
    }
}

#[test]
fn should_preserve_storage_shares_beyond_the_genesis_window() {
    let mut chain = Chain::new(20);
    chain
        .platform
        .drive
        .config
        .batching_consistency_verification = true;
    chain.block(0, fees(0));
    chain.block(1000, BlockFeesV0::default());
    let (shares, leftover) = reference_distribution(10_000_000, 1000, 20);
    assert_eq!(leftover, 0);
    chain.block(1001, BlockFeesV0::default());
    assert_eq!(
        chain.finalized(1000).total_distributed_storage_fees,
        shares[&1000]
    );
    assert_eq!(
        chain
            .platform
            .drive
            .get_epoch_storage_credits_for_distribution(
                &Epoch::new(1001).unwrap(),
                None,
                PlatformVersion::latest(),
            )
            .unwrap(),
        shares[&1001]
    );
}

#[test]
fn should_balance_every_block_across_six_epochs_with_fees_and_refunds() {
    let mut chain = Chain::new(20);
    let mut rng = StdRng::seed_from_u64(8729);
    for index in 0..200 {
        let epoch = index * 6 / 200;
        chain.block(
            epoch,
            BlockFeesV0 {
                processing_fee: rng.gen_range(1..100_000),
                storage_fee: rng.gen_range(1_000_000..10_000_000),
                archive_fee: rng.gen_range(0..10_000_000),
                refunds_per_epoch: CreditsPerEpoch::from_iter([(epoch, rng.gen_range(1..10_000))]),
                ..Default::default()
            },
        );
    }
    assert_eq!(chain.finalized(4).total_blocks_in_epoch, 33);
}

#[test]
fn should_keep_only_the_rounding_remainder_and_the_new_blocks_archive_fee() {
    let mut chain = Chain::new(20);
    chain.block(0, fees(1_234_567));
    let before = chain.aggregate();
    chain.block(1, fees(42));
    let distributed = chain.items().values().sum::<u64>();
    let (_, leftover) = reference_distribution(before, 1, 20);
    assert_eq!(before, distributed + leftover);
    assert_eq!(chain.aggregate(), leftover + 42);
}

#[test]
fn should_spread_archive_and_storage_credits_on_the_same_curve() {
    for era in [20, 40] {
        let mut chain = Chain::new(era);
        chain.block(0, fees(10_000_000));
        chain.block(1, fees(0));
        let items = chain.items();
        assert_eq!(items, reference_distribution(10_000_000, 1, era).0);
        for (index, share) in items {
            let storage = chain
                .platform
                .drive
                .get_epoch_storage_credits_for_distribution(
                    &Epoch::new(index).unwrap(),
                    None,
                    PlatformVersion::latest(),
                )
                .unwrap();
            assert_eq!(storage, share, "epoch {index}");
        }
    }
}

#[test]
fn should_leave_epoch_items_untouched_for_an_empty_archive_pool() {
    let chain = Chain::new(20);
    let version = PlatformVersion::latest();
    // An invalid item makes a range read observable even if the spread writes nothing.
    let mut seed = GroveDbOpBatch::new();
    seed.add_insert(
        Epoch::new(1).unwrap().get_path_vec(),
        KEY_POOL_ARCHIVE_FEES.to_vec(),
        Element::new_item(vec![1]),
    );
    chain
        .platform
        .drive
        .grove_apply_batch(seed, false, None, &version.drive)
        .unwrap();
    assert!(chain
        .platform
        .drive
        .fetch_epoch_archive_fee_items(1, 1, None, version)
        .is_err());
    let mut batch = GroveDbOpBatch::new();
    let outcome = chain
        .platform
        .add_distribute_archive_fee_to_epochs_operations(
            1,
            Some(0),
            None,
            &mut batch,
            PlatformVersion::latest(),
        )
        .unwrap();
    assert_eq!(outcome, Default::default());
    assert!(batch.is_empty());
}

#[test]
fn should_pay_and_finalize_epochs_with_and_without_archive_shares() {
    let mut chain = Chain::new(20);
    chain.block(0, fees(10_000_000));
    for epoch in 0..=1 {
        let balance = chain.balance();
        let pools = chain
            .platform
            .drive
            .get_epoch_total_credits_for_distribution(
                &Epoch::new(epoch).unwrap(),
                None,
                PlatformVersion::latest(),
            )
            .unwrap();
        assert_eq!(pools.archive_pool_credits > 0, epoch == 1);
        let before = chain.aggregate();
        let outcome = chain.block(epoch + 1, fees(2_000_000));
        assert_eq!(outcome.payouts.unwrap().paid_epoch_index, epoch);
        let summary = chain.finalized(epoch);
        assert_eq!(
            summary.total_distributed_archive_fees,
            pools.archive_pool_credits
        );
        assert_eq!(summary.total_created_archive_fees, before);
        assert!(summary.core_block_rewards > 0);
        assert_eq!(summary.core_block_rewards, outcome.credit_mints);
        assert_eq!(
            chain.balance() - balance,
            pools.processing_pool_credits
                + pools.storage_pool_credits
                + pools.archive_pool_credits
                + summary.core_block_rewards
        );
        assert!(!chain.items().contains_key(&epoch));
    }
}

#[test]
fn should_recycle_every_skipped_archive_share_even_with_an_empty_aggregate() {
    for (current, aggregate) in [(8, 1_000_000_000), (8, 0), (6, 1_000_000_000)] {
        let mut chain = Chain::new(20);
        for epoch in 0..4 {
            chain.block(epoch, fees(1_000_000_000));
        }
        chain.block(4, fees(aggregate));
        assert_eq!(chain.aggregate(), aggregate);
        let before = chain.items();
        let skipped: u64 = (5..current).map(|index| before[&index]).sum();
        assert!(before[&4] > 0 && skipped > 0);
        let mut batch = GroveDbOpBatch::new();
        let outcome = chain
            .platform
            .add_distribute_archive_fee_to_epochs_operations(
                current,
                Some(4),
                None,
                &mut batch,
                PlatformVersion::latest(),
            )
            .unwrap();
        let payout = chain.block(current, fees(17)).payouts.unwrap();
        assert_eq!(payout.paid_epoch_index, 4);
        let after = chain.items();
        assert!(
            after.keys().all(|index| *index >= current),
            "stranded archive shares: {:?}",
            after.range(..current).collect::<Vec<_>>()
        );
        assert_eq!(
            chain.finalized(4).total_distributed_archive_fees,
            before[&4]
        );
        assert_eq!(
            chain.finalized(4).total_created_archive_fees,
            aggregate + skipped
        );
        assert_eq!(outcome.recycled_from_skipped_epochs, skipped);
        assert_eq!(outcome.total_distributed_archive_fees, aggregate + skipped);
        let (shares, leftover) = reference_distribution(aggregate + skipped, current, 20);
        let mut expected = before;
        expected.retain(|index, _| *index >= current);
        for (epoch, share) in shares {
            *expected.entry(epoch).or_default() += share;
        }
        assert_eq!(after, expected);
        assert_eq!(chain.aggregate(), leftover + 17);
    }
}

#[test]
fn should_floor_each_share_and_write_only_nonzero_items() {
    for amount in [1, 399, 999] {
        let mut chain = Chain::new(20);
        chain.block(0, fees(amount));
        chain.block(1, fees(0));
        let (expected, leftover) = reference_distribution(amount, 1, 20);
        assert_eq!(chain.items(), expected);
        assert_eq!(chain.aggregate(), leftover);
        if amount == 999 {
            assert_eq!(expected.len(), 440);
            assert_eq!(expected.values().sum::<u64>(), 540);
            assert_eq!(leftover, 459);
        } else {
            assert!(expected.is_empty());
            assert_eq!(leftover, amount);
        }
    }
}

#[test]
fn should_reject_archive_pool_overflow_before_applying_any_operation() {
    let chain = Chain::new(20);
    let version = PlatformVersion::latest();
    let before = i64::MAX as u64 - 1;
    let seed =
        GroveDbOpBatch::from_operations(vec![add_update_archive_fee_distribution_pool_operation(
            before,
        )
        .unwrap()]);
    chain
        .platform
        .drive
        .grove_apply_batch(seed, false, None, &version.drive)
        .unwrap();
    let collect = |cached| {
        chain
            .platform
            .add_distribute_block_fees_into_pools_operations(
                &Epoch::new(0).unwrap(),
                &fees(2).into(),
                Some(0),
                cached,
                None,
                &mut vec![],
                version,
            )
    };
    assert!(
        matches!(collect(None), Err(Error::Drive(DriveError::Protocol(err))) if matches!(*err, ProtocolError::Overflow(_)))
    );
    assert!(matches!(
        collect(Some(u64::MAX - 1)),
        Err(Error::Execution(ExecutionError::Overflow(_)))
    ));
    assert_eq!(chain.aggregate(), before);
}

#[test]
fn should_reject_overflow_when_adding_recycled_archive_fees_to_the_pool() {
    let chain = Chain::new(20);
    let version = PlatformVersion::latest();
    let mut seed = GroveDbOpBatch::new();
    seed.push(add_update_archive_fee_distribution_pool_operation(2).unwrap());
    // Model corrupt state with offsetting storage entries so each signed sum tree
    // fits. The two skipped shares total u64::MAX - 1 before adding the pool.
    for index in [1, 2] {
        let path = Epoch::new(index).unwrap().get_path_vec();
        seed.add_insert(
            path.clone(),
            KEY_POOL_ARCHIVE_FEES.to_vec(),
            Element::new_sum_item(i64::MAX),
        );
        seed.add_insert(
            path,
            KEY_POOL_STORAGE_FEES.to_vec(),
            Element::new_sum_item(-i64::MAX),
        );
    }
    chain
        .platform
        .drive
        .grove_apply_batch(seed, false, None, &version.drive)
        .unwrap();

    let mut batch = GroveDbOpBatch::new();
    let result = chain
        .platform
        .add_distribute_archive_fee_to_epochs_operations(3, Some(0), None, &mut batch, version);
    assert!(matches!(
        result,
        Err(Error::Execution(ExecutionError::Overflow(
            "overflow adding recycled archive fees to the pool"
        )))
    ));
    assert_eq!(batch.len(), 2);
    assert_eq!(chain.aggregate(), 2);
    assert_eq!(chain.items().len(), 2);
}

#[test]
fn should_check_the_spread_horizon_independently_of_epoch_initialization() {
    let mut chain = Chain::new(20);
    let mut batch = GroveDbOpBatch::new();
    // The last share can fit even when the extra tree initialized by a full change cannot.
    let version = PlatformVersion::latest();
    chain
        .platform
        .add_distribute_archive_fee_to_epochs_operations(
            64_280,
            Some(64_279),
            None,
            &mut batch,
            version,
        )
        .unwrap();
    for (era, current) in [(20, 64_281), (20, 64_536), (1_311, 1), (0, 1)] {
        chain.platform.config.drive.epochs_per_era = era;
        let result = chain
            .platform
            .add_distribute_archive_fee_to_epochs_operations(
                current,
                Some(current - 1),
                None,
                &mut batch,
                version,
            );
        if era == 0 {
            assert!(matches!(
                result,
                Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
            ));
        } else {
            assert!(matches!(
                result,
                Err(Error::Execution(ExecutionError::Overflow(_)))
            ));
        }
        assert!(batch.is_empty());
    }
}

#[test]
fn should_preserve_the_protocol_15_block_end_batch_operation_for_operation() {
    let version = PlatformVersion::get(15).unwrap();
    let mut config = PlatformConfig::default();
    config.drive.epochs_per_era = 20;
    let platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(15)
        .with_config(config)
        .build_with_mock_rpc()
        .set_genesis_state_with_activation_info(0, 1);
    let tx = platform.drive.grove.start_transaction();
    let proposer = [42; 32];
    let (_, _, mut context) = helpers::block_execution_context(&platform, 0, 0, 1, None, proposer);
    context.set_block_platform_state((**platform.state.load()).clone());
    let (batch, outcome) = platform
        .block_fee_operations_v0(
            &context,
            BlockFeesV0 {
                processing_fee: 17,
                storage_fee: 43,
                archive_fee: 99,
                ..Default::default()
            }
            .into(),
            &tx,
            version,
        )
        .unwrap();
    assert_eq!(outcome.fees_in_pools.archive_fees, 0);
    let epoch = Epoch::new(0).unwrap();
    let mut expected = GroveDbOpBatch::new();
    Epoch::new(1_000)
        .unwrap()
        .add_init_empty_without_storage_operations(&mut expected);
    expected.push(epoch.update_start_block_height_operation(1));
    expected.push(epoch.update_start_block_core_height_operation(1));
    expected.push(epoch.init_proposers_tree_operation());
    expected.push(epoch.update_fee_multiplier_operation(1_000));
    expected.push(epoch.update_start_time_operation(1));
    expected.push(epoch.update_protocol_version_operation(15));
    expected.push(Epoch::new(1).unwrap().update_protocol_version_operation(15));
    let [DriveOperation::GroveDBOpBatch(init), DriveOperation::GroveDBOperation(count), DriveOperation::GroveDBOperation(processing), DriveOperation::GroveDBOperation(storage)] =
        batch.as_slice()
    else {
        panic!("unexpected block-end batch {batch:?}");
    };
    assert_eq!(
        init.clone().into_iter().collect::<Vec<_>>(),
        expected.into_iter().collect::<Vec<_>>()
    );
    assert_eq!(
        *count,
        epoch.update_proposer_block_count_operation(&proposer, 1)
    );
    assert_eq!(
        *processing,
        epoch.update_processing_fee_pool_operation(17).unwrap()
    );
    assert_eq!(
        *storage,
        update_storage_fee_distribution_pool_operation(43).unwrap()
    );

    platform.create_mn_shares_contract(Some(&tx), version);
    create_test_identity(&platform.drive, proposer, Some(7), Some(&tx), version).unwrap();
    platform
        .drive
        .apply_drive_operations(
            batch,
            true,
            &context.block_state_info().to_block_info(epoch),
            Some(&tx),
            version,
        )
        .unwrap();

    let (block, _, mut context) =
        helpers::block_execution_context(&platform, 0, 1, 2, Some(1), proposer);
    context.set_block_platform_state((**platform.state.load()).clone());
    let (batch, outcome) = platform
        .block_fee_operations_v0(
            &context,
            BlockFeesV0 {
                processing_fee: 19,
                storage_fee: 47,
                archive_fee: 101,
                ..Default::default()
            }
            .into(),
            &tx,
            version,
        )
        .unwrap();
    assert_eq!(outcome.fees_in_pools.archive_fees, 0);
    let [DriveOperation::GroveDBOpBatch(init), DriveOperation::GroveDBOperation(count), mint, payout, DriveOperation::GroveDBOpBatch(paid), DriveOperation::GroveDBOperation(processing), DriveOperation::GroveDBOperation(storage)] =
        batch.as_slice()
    else {
        panic!("unexpected epoch-change batch");
    };
    let DriveOperation::SystemOperation(SystemOperationType::AddToSystemCredits { amount }) = mint
    else {
        panic!("expected a Core reward mint");
    };
    let DriveOperation::IdentityOperation(IdentityOperationType::AddToIdentityBalance {
        identity_id,
        added_balance,
    }) = payout
    else {
        panic!("expected a proposer payout");
    };
    let current = Epoch::new(1).unwrap();
    let mut expected = GroveDbOpBatch::new();
    Epoch::new(1_001)
        .unwrap()
        .add_init_empty_without_storage_operations(&mut expected);
    expected.push(current.update_start_block_height_operation(2));
    expected.push(current.update_start_block_core_height_operation(2));
    expected.push(current.init_proposers_tree_operation());
    expected.push(current.update_fee_multiplier_operation(1_000));
    expected.push(current.update_start_time_operation(block.block_time_ms));
    expected.push(current.update_protocol_version_operation(15));
    expected.push(Epoch::new(2).unwrap().update_protocol_version_operation(15));
    // Each share of the 43 credits rounds down to zero. Storage still writes every epoch.
    for index in 1..=1_000 {
        expected.push(
            Epoch::new(index)
                .unwrap()
                .update_storage_fee_pool_operation(0)
                .unwrap(),
        );
    }
    assert_eq!(init.len(), expected.len());
    for (actual, expected) in init.clone().into_iter().zip(expected) {
        assert_eq!(actual, expected);
    }
    assert_eq!(
        *count,
        current.update_proposer_block_count_operation(&proposer, 1)
    );
    let core_block_rewards = epoch_core_reward_credits_for_distribution(
        1,
        2,
        platform.config.network.core_subsidy_halving_interval(),
        version,
    )
    .unwrap();
    assert_eq!(*amount, core_block_rewards);
    assert_eq!(*identity_id, proposer);
    assert_eq!(*added_balance, core_block_rewards + 17);

    let mut expected = GroveDbOpBatch::new();
    epoch.add_mark_as_paid_operations(&mut expected);
    expected.push(update_unpaid_epoch_index_operation(1));
    expected.push(
        platform
            .drive
            .add_epoch_final_info_operation(
                &epoch,
                FinalizedEpochInfo::V0(FinalizedEpochInfoV0 {
                    first_block_time: 1,
                    first_block_height: 1,
                    total_blocks_in_epoch: 1,
                    first_core_block_height: 1,
                    next_epoch_start_core_block_height: 2,
                    total_processing_fees: 17,
                    total_distributed_storage_fees: 0,
                    total_created_storage_fees: 43,
                    core_block_rewards,
                    block_proposers: BTreeMap::from([(Identifier::new(proposer), 1)]),
                    fee_multiplier_permille: 1_000,
                    protocol_version: 15,
                }),
                version,
            )
            .unwrap(),
    );
    assert_eq!(
        paid.clone().into_iter().collect::<Vec<_>>(),
        expected.into_iter().collect::<Vec<_>>()
    );
    assert_eq!(
        *processing,
        current.update_processing_fee_pool_operation(19).unwrap()
    );
    assert_eq!(
        *storage,
        update_storage_fee_distribution_pool_operation(43 + 47).unwrap()
    );
}

#[test]
fn should_check_the_shared_horizon_before_initialization_or_distribution() {
    let mut chain = Chain::new(20);
    chain.block(0, fees(1_000_000));
    let version = PlatformVersion::latest();
    let fees: BlockFees = fees(0).into();
    for (era, current, previous) in [
        (0, 1, 0u16),
        (20, 64_280, 64_279),
        (20, 64_281, 64_280),
        (20, 64_536, 0),
        (1_311, 1, 0),
    ] {
        chain.platform.config.drive.epochs_per_era = era;
        let previous_time =
            u64::from(previous) * chain.platform.config.execution.epoch_time_length_s * 1_000 + 1;
        let (_, _, context) = helpers::block_execution_context(
            &chain.platform,
            0,
            current,
            2,
            Some(previous_time),
            chain.proposer,
        );
        let mut batch = vec![];
        let error = chain
            .platform
            .add_process_epoch_change_operations(&context, &fees, None, &mut batch, version)
            .unwrap_err();
        assert!(batch.is_empty());
        if era == 0 {
            assert!(matches!(
                error,
                Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "epochs_per_era must be positive"
                ))
            ));
        } else {
            assert!(matches!(
                error,
                Error::Execution(ExecutionError::Overflow(
                    "the epoch horizon passes the last representable epoch"
                ))
            ));
        }
        // The shipped generation fails encoding the first unrepresentable tree.
        if era == 20 {
            let legacy = chain.platform.add_process_epoch_change_operations(
                &context,
                &fees,
                None,
                &mut batch,
                PlatformVersion::get(15).unwrap(),
            );
            assert!(matches!(
                legacy,
                Err(Error::Protocol(ProtocolError::Overflow(
                    "stored epoch index too high"
                )))
            ));
            assert!(batch.is_empty());
        }
    }
}

#[test]
fn should_balance_the_last_representable_epoch_change_with_both_pools_positive() {
    let mut chain = Chain::new(20);
    let version = PlatformVersion::latest();
    // Seed exactly the trees reached by the preceding block, without replaying the chain.
    let previous = Epoch::new(64_278).unwrap();
    let time =
        u64::from(previous.index) * chain.platform.config.execution.epoch_time_length_s * 1_000 + 1;
    let mut batch = GroveDbOpBatch::new();
    for index in previous.index..MAX_EPOCH {
        Epoch::new(index)
            .unwrap()
            .add_init_empty_operations(&mut batch)
            .unwrap();
    }
    previous.add_init_current_operations(1_000, 1, 1, time, version.protocol_version, &mut batch);
    batch.push(previous.update_processing_fee_pool_operation(0).unwrap());
    batch.push(previous.update_proposer_block_count_operation(&chain.proposer, 1));
    batch.push(update_unpaid_epoch_index_operation(previous.index));
    batch.push(update_storage_fee_distribution_pool_operation(10_000_000).unwrap());
    batch.push(add_update_archive_fee_distribution_pool_operation(10_000_000).unwrap());
    chain
        .platform
        .drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    chain
        .platform
        .drive
        .add_to_system_credits(20_000_000, None, version)
        .unwrap();
    chain.previous_time = Some(time);
    chain.height = 1;
    chain.block(64_279, fees(17));
    let items = chain.items();
    assert_eq!(items.len(), 1_000);
    assert_eq!(items.last_key_value().unwrap().0, &(MAX_EPOCH - 1));
    assert_eq!(
        chain.finalized(previous.index).total_created_archive_fees,
        10_000_000
    );
}

#[test]
fn should_preserve_in_block_processing_credits_on_first_block_of_epoch() {
    let mut chain = Chain::new(20);
    let version = PlatformVersion::latest();
    chain.block(0, fees(0));

    let pre_deposited = 50_000u64;
    let block_processing = 12_000u64;
    let block_fees = BlockFeesV0 {
        processing_fee: block_processing,
        storage_fee: 0,
        archive_fee: 3_000,
        ..Default::default()
    };

    chain.height += 1;
    let (block, _, mut context) = helpers::block_execution_context(
        &chain.platform,
        0,
        1,
        chain.height,
        chain.previous_time,
        chain.proposer,
    );
    context.set_block_platform_state((**chain.platform.state.load()).clone());
    let drive = &chain.platform.drive;
    let tx = drive.grove.start_transaction();

    // Simulate credits deposited into the new epoch's processing pool earlier in the
    // same block transaction (for example from vote-poll settlement or debt repayment).
    let epoch_1 = Epoch::new(1).unwrap();
    let mut pre_batch = GroveDbOpBatch::new();
    pre_batch.push(
        epoch_1
            .update_processing_fee_pool_operation(pre_deposited)
            .unwrap(),
    );
    drive
        .grove_apply_batch(pre_batch, false, Some(&tx), &version.drive)
        .unwrap();
    drive
        .add_to_system_credits(
            pre_deposited + block_processing + block_fees.archive_fee,
            Some(&tx),
            version,
        )
        .unwrap();

    let outcome = chain
        .platform
        .process_block_fees_and_validate_sum_trees(&context, block_fees.into(), &tx, version)
        .unwrap();
    drive.commit_transaction(tx, &version.drive).unwrap();
    chain.previous_time = Some(block.block_time_ms);

    assert_eq!(
        outcome.fees_in_pools.processing_fees,
        pre_deposited + block_processing
    );
    let stored = drive
        .get_epoch_processing_credits_for_distribution(&epoch_1, None, version)
        .unwrap();
    assert_eq!(stored, pre_deposited + block_processing);
    assert!(drive
        .calculate_total_credits_balance(None, &version.drive)
        .unwrap()
        .ok()
        .unwrap());
}
