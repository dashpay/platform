#[cfg(feature = "verify")]
use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_FINISHED_EPOCH_INFO;
use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_STORAGE_FEES;
use crate::drive::credit_pools::epochs::operations_factory::EpochOperations;
use crate::drive::credit_pools::epochs::paths::EpochProposers;
use crate::drive::credit_pools::pools_vec_path;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use crate::util::batch::GroveDbOpBatch;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
#[cfg(feature = "verify")]
use dpp::block::epoch::MAX_EPOCH;
use dpp::block::epoch::{Epoch, EPOCH_KEY_OFFSET};
#[cfg(feature = "verify")]
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters;
use dpp::block::finalized_epoch_info::v0::FinalizedEpochInfoV0;
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::version::PlatformVersion;
use grovedb::Element;

#[test]
fn should_update_storage_by_epoch_across_pool_keys() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let mut batch = GroveDbOpBatch::new();
    batch.add_insert(pools_vec_path(), vec![0x6d], Element::new_sum_item(41));
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    drive.add_to_system_credits(41, None, version).unwrap();
    for boundary in [0x6d00, 0x7000, 0x7300, 0x7500] {
        let last = boundary - EPOCH_KEY_OFFSET;
        let first = last - 1;
        let mut batch = GroveDbOpBatch::new();
        for (index, credits) in [(first, 11), (last, 22)] {
            let epoch = Epoch::new(index).unwrap();
            epoch.add_init_empty_without_storage_operations(&mut batch);
            batch.push(epoch.update_storage_fee_pool_operation(credits).unwrap());
        }
        drive
            .grove_apply_batch(batch, false, None, &version.drive)
            .unwrap();
        let mut batch = GroveDbOpBatch::new();
        drive
            .add_update_epoch_storage_fee_pools_sequence_operations(
                &mut batch,
                [(first, 1), (last, 2)].into_iter().collect(),
                None,
                version,
            )
            .unwrap();
        drive
            .grove_apply_batch(batch, false, None, &version.drive)
            .unwrap();
        for (index, expected) in [(first, 12), (last, 24)] {
            assert_eq!(
                drive
                    .get_epoch_storage_credits_for_distribution(
                        &Epoch::new(index).unwrap(),
                        None,
                        version
                    )
                    .unwrap(),
                expected
            );
        }
        drive.add_to_system_credits(36, None, version).unwrap();
        assert!(drive
            .calculate_total_credits_balance(None, &version.drive)
            .unwrap()
            .ok()
            .unwrap());
    }
}

#[test]
fn should_distinguish_missing_and_non_sum_epoch_storage_rows() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let mut batch = GroveDbOpBatch::new();
    let first = Epoch::new(5000).unwrap();
    let last = Epoch::new(5001).unwrap();
    first.add_init_empty_without_storage_operations(&mut batch);
    last.add_init_empty_without_storage_operations(&mut batch);
    batch.push(last.update_storage_fee_pool_operation(8).unwrap());
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    let mut batch = GroveDbOpBatch::new();
    drive
        .add_update_epoch_storage_fee_pools_sequence_operations(
            &mut batch,
            [(first.index, 1), (last.index, 2)].into_iter().collect(),
            None,
            version,
        )
        .unwrap();
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    assert_eq!(
        drive
            .get_epoch_storage_credits_for_distribution(&first, None, version)
            .unwrap(),
        1
    );
    assert_eq!(
        drive
            .get_epoch_storage_credits_for_distribution(&last, None, version)
            .unwrap(),
        10
    );
    let mut batch = GroveDbOpBatch::new();
    batch.add_insert(
        first.get_path_vec(),
        KEY_POOL_STORAGE_FEES.to_vec(),
        Element::new_item(vec![1]),
    );
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    assert!(matches!(
        drive.add_update_epoch_storage_fee_pools_sequence_operations(
            &mut GroveDbOpBatch::new(),
            [(first.index, 1)].into_iter().collect(),
            None,
            version
        ),
        Err(Error::Drive(DriveError::UnexpectedElementType(_)))
    ));
}

#[test]
fn should_reject_unrepresentable_epoch_info_limits() {
    for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let drive = setup_drive_with_initial_state_structure(Some(version));
        for count in [13_108, 16_383] {
            assert!(matches!(
                drive.prove_epochs_infos(0, count, false, None, version),
                Err(Error::Query(QuerySyntaxError::InvalidLimit(_)))
            ));
            assert!(matches!(
                drive.get_epochs_infos(0, count, false, None, version),
                Err(Error::Query(QuerySyntaxError::InvalidLimit(_)))
            ));
        }
    }
}

#[cfg(feature = "verify")]
#[test]
fn should_reject_unrepresentable_epoch_verification_limits() {
    for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        for count in [13_108, 16_383] {
            assert!(matches!(
                Drive::verify_epoch_infos(&[], 0, None, count, false, version),
                Err(Error::Query(QuerySyntaxError::InvalidLimit(_)))
            ));
        }
    }
}

#[cfg(feature = "verify")]
#[test]
fn should_prove_the_largest_representable_epoch_info_count() {
    for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let drive = setup_drive_with_initial_state_structure(Some(version));
        let count = u16::MAX / 5;
        let proof = drive
            .prove_epochs_infos(0, count, false, None, version)
            .unwrap();
        let (_, infos) = Drive::verify_epoch_infos(&proof, 0, None, count, false, version).unwrap();
        assert_eq!(
            infos,
            drive
                .get_epochs_infos(0, count, false, None, version)
                .unwrap()
        );
    }
}

#[cfg(feature = "verify")]
#[test]
fn should_verify_epoch_probes_at_both_query_bounds() {
    let version = PlatformVersion::latest();
    let previous = PlatformVersion::get(15).unwrap();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let mut batch = GroveDbOpBatch::new();
    Epoch::new(0)
        .unwrap()
        .add_init_current_operations(1000, 1, 50, 1234, 15, &mut batch);
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    // The initial SDK probe reads epoch zero before selecting a protocol version.
    for (prover, verifier) in [(previous, version), (version, previous)] {
        let proof = drive.prove_epochs_infos(0, 1, true, None, prover).unwrap();
        let (_, infos) = Drive::verify_epoch_infos(&proof, 0, Some(0), 1, true, verifier).unwrap();
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].index(), 0);
    }
    for (start, ascending) in [(0, true), (MAX_EPOCH, false)] {
        let proof = drive
            .prove_epochs_infos(start, 2, ascending, None, version)
            .unwrap();
        let (_, infos) =
            Drive::verify_epoch_infos(&proof, 0, Some(start), 2, ascending, version).unwrap();
        assert_eq!(
            infos,
            drive
                .get_epochs_infos(start, 2, ascending, None, version)
                .unwrap()
        );
    }
}

#[cfg(feature = "verify")]
#[test]
fn should_prove_the_current_epoch_across_a_key_prefix() {
    let version = PlatformVersion::latest();
    for current in [1, 255, 256] {
        let drive = started_pair(current, version);
        for (start, expected) in [
            (current - 1, vec![current - 1, current]),
            (current, vec![current]),
            (current + 1, vec![]),
        ] {
            let proof = drive
                .prove_epochs_infos(start, 2, true, None, version)
                .unwrap();
            let (_, verified) =
                Drive::verify_epoch_infos(&proof, current, Some(start), 2, true, version).unwrap();
            assert_eq!(
                verified.iter().map(|info| info.index()).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                verified,
                drive
                    .get_epochs_infos(start, 2, true, None, version)
                    .unwrap()
            );
        }
    }
}

fn started_pair(last: u16, version: &PlatformVersion) -> Drive {
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let mut batch = GroveDbOpBatch::new();
    for index in [last - 1, last] {
        let epoch = Epoch::new(index).unwrap();
        if !drive.has_epoch_tree_exists(&epoch, None, version).unwrap() {
            epoch.add_init_empty_operations(&mut batch).unwrap();
        }
        epoch.add_init_current_operations(
            1000,
            u64::from(index),
            50,
            1234,
            version.protocol_version,
            &mut batch,
        );
    }
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    drive
}

#[cfg(feature = "verify")]
#[test]
fn should_prove_complete_epoch_rows_across_pool_keys() {
    let version = PlatformVersion::latest();
    for boundary in [0x6c00, 0x6d00, 0x7000, 0x7300, 0x7500] {
        let last = boundary - EPOCH_KEY_OFFSET;
        let drive = started_pair(last, version);
        if boundary == 0x6d00 {
            let mut batch = GroveDbOpBatch::new();
            batch.add_insert(pools_vec_path(), vec![0x6d], Element::new_sum_item(41));
            drive
                .grove_apply_batch(batch, false, None, &version.drive)
                .unwrap();
        }
        for (start, ascending) in [(last - 1, true), (last, false)] {
            let infos = drive
                .get_epochs_infos(start, 2, ascending, None, version)
                .unwrap();
            assert_eq!(
                infos.iter().map(|info| info.index()).collect::<Vec<_>>(),
                [last - 1, last]
            );
            let proof = drive
                .prove_epochs_infos(start, 2, ascending, None, version)
                .unwrap();
            let (_, verified) =
                Drive::verify_epoch_infos(&proof, last, Some(start), 2, ascending, version)
                    .unwrap();
            assert_eq!(verified, infos);
            let versions = drive
                .get_epochs_protocol_versions(start, Some(2), ascending, None, version)
                .unwrap();
            assert_eq!(versions.into_keys().collect::<Vec<_>>(), [last - 1, last]);
        }
    }
}

#[test]
fn should_return_no_start_heights_for_empty_or_reversed_ranges() {
    let version = PlatformVersion::latest();
    let drive = started_pair(2, version);
    for (from, to) in [(2, 2), (2, 1)] {
        assert_eq!(
            drive
                .get_first_epoch_start_block_info_between_epochs(from, to, None, version)
                .unwrap(),
            None
        );
    }
}

#[test]
fn should_read_both_start_heights_after_a_pool_key() {
    let version = PlatformVersion::latest();
    let last = 0x7300 - EPOCH_KEY_OFFSET;
    let drive = started_pair(last, version);
    let info = drive
        .get_first_epoch_start_block_info_between_epochs(last - 1, last, None, version)
        .unwrap()
        .unwrap();
    assert_eq!(info.epoch_index, last);
    assert_eq!(info.start_block_height, u64::from(last));
    assert_eq!(info.start_block_core_height, 50);
}

#[test]
fn should_read_finalized_epochs_across_a_pool_key() {
    let version = PlatformVersion::latest();
    let last = 0x7300 - EPOCH_KEY_OFFSET;
    let drive = started_pair(last, version);
    let info = finalized_info(last, version);
    let op = drive
        .add_epoch_final_info_operation(&Epoch::new(last).unwrap(), info.clone(), version)
        .unwrap();
    drive
        .grove_apply_operation(op, false, None, &version.drive)
        .unwrap();
    let rows: Vec<_> = drive
        .get_finalized_epoch_infos(last - 1, false, last, true, 1, None, version)
        .unwrap();
    assert_eq!(rows, [(last, info)]);
    let descending: Vec<_> = drive
        .get_finalized_epoch_infos(last, true, last - 1, true, 2, None, version)
        .unwrap();
    assert_eq!(descending, rows);
    #[cfg(feature = "verify")]
    {
        let proof = drive
            .prove_finalized_epoch_infos(last - 1, false, last, true, None, version)
            .unwrap();
        let (_, verified) =
            Drive::verify_finalized_epoch_infos(&proof, last - 1, false, last, true, version)
                .unwrap();
        assert_eq!(verified, rows);
    }
}

fn finalized_info(index: u16, version: &PlatformVersion) -> FinalizedEpochInfo {
    FinalizedEpochInfo::V0(FinalizedEpochInfoV0 {
        first_block_time: 1234,
        first_block_height: u64::from(index),
        total_blocks_in_epoch: 10,
        first_core_block_height: 50,
        next_epoch_start_core_block_height: 60,
        total_processing_fees: 0,
        total_distributed_storage_fees: 0,
        total_created_storage_fees: 0,
        core_block_rewards: 0,
        block_proposers: Default::default(),
        fee_multiplier_permille: 1000,
        protocol_version: version.protocol_version,
    })
}

#[test]
fn should_exclude_finalized_epochs_at_either_prefix_endpoint() {
    let version = PlatformVersion::latest();
    let drive = started_pair(256, version);
    let mut batch = GroveDbOpBatch::new();
    for index in [255, 256] {
        batch.push(
            drive
                .add_epoch_final_info_operation(
                    &Epoch::new(index).unwrap(),
                    finalized_info(index, version),
                    version,
                )
                .unwrap(),
        );
    }
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    for (start, end) in [(255, 256), (256, 255)] {
        for include_start in [false, true] {
            let expected = if include_start { start } else { end };
            let rows: Vec<_> = drive
                .get_finalized_epoch_infos(
                    start,
                    include_start,
                    end,
                    !include_start,
                    2,
                    None,
                    version,
                )
                .unwrap();
            assert_eq!(rows, [(expected, finalized_info(expected, version))]);
            #[cfg(feature = "verify")]
            {
                let proof = drive
                    .prove_finalized_epoch_infos(
                        start,
                        include_start,
                        end,
                        !include_start,
                        None,
                        version,
                    )
                    .unwrap();
                let (_, verified) = Drive::verify_finalized_epoch_infos(
                    &proof,
                    start,
                    include_start,
                    end,
                    !include_start,
                    version,
                )
                .unwrap();
                assert_eq!(verified, rows);
            }
        }
    }
}

#[test]
fn should_preserve_storage_and_epoch_reads_for_consecutive_indices() {
    for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let drive = started_pair(2, version);
        let epoch = Epoch::new(2).unwrap();
        let mut batch = GroveDbOpBatch::new();
        drive
            .add_update_epoch_storage_fee_pools_sequence_operations(
                &mut batch,
                [(1, 12), (2, 24)].into_iter().collect(),
                None,
                version,
            )
            .unwrap();
        let info = finalized_info(2, version);
        batch.push(
            drive
                .add_epoch_final_info_operation(&epoch, info.clone(), version)
                .unwrap(),
        );
        drive
            .grove_apply_batch(batch, false, None, &version.drive)
            .unwrap();
        assert_eq!(
            drive
                .get_epoch_storage_credits_for_distribution(&epoch, None, version)
                .unwrap(),
            24
        );
        let start = drive
            .get_first_epoch_start_block_info_between_epochs(1, 2, None, version)
            .unwrap()
            .unwrap();
        assert_eq!(start.epoch_index, 2);
        let rows: Vec<_> = drive
            .get_finalized_epoch_infos(1, false, 2, true, 1, None, version)
            .unwrap();
        assert_eq!(rows, [(2, info)]);
    }
}

#[cfg(feature = "verify")]
#[test]
fn should_require_an_item_for_a_proved_finalized_epoch() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let mut batch = GroveDbOpBatch::new();
    batch.add_insert(
        Epoch::new(1).unwrap().get_path_vec(),
        KEY_FINISHED_EPOCH_INFO.to_vec(),
        Element::new_sum_item(1),
    );
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    let proof = drive
        .prove_finalized_epoch_infos(1, true, 1, true, None, version)
        .unwrap();
    let result = Drive::verify_finalized_epoch_infos(&proof, 1, true, 1, true, version);
    assert!(
        matches!(
            result,
            Err(Error::Drive(DriveError::UnexpectedElementType(
                "finalized epoch info must be an item"
            )))
        ),
        "unexpected result: {result:?}"
    );
}
