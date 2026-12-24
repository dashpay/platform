use super::*;
use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_ARCHIVE_FEES;
#[cfg(feature = "verify")]
use crate::drive::credit_pools::epochs::epoch_key_constants::{
    KEY_FEE_MULTIPLIER, KEY_PROTOCOL_VERSION, KEY_START_BLOCK_CORE_HEIGHT, KEY_START_BLOCK_HEIGHT,
    KEY_START_TIME,
};
use crate::drive::credit_pools::epochs::epochs_root_tree_key_constants::KEY_ARCHIVE_FEE_POOL;
use crate::drive::credit_pools::epochs::operations_factory::EpochOperations;
#[cfg(feature = "verify")]
use crate::drive::credit_pools::epochs::paths::encode_epoch_index_key;
use crate::drive::credit_pools::epochs::paths::epoch_key_from_path;
use crate::drive::credit_pools::epochs::paths::EpochProposers;
use crate::drive::credit_pools::operations::add_update_archive_fee_distribution_pool_operation;
use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use crate::util::batch::GroveDbOpBatch;
#[cfg(feature = "verify")]
use crate::util::common::epoch_queries::epoch_infos_query;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::epoch::Epoch;
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters;
use dpp::fee::epoch::SignedCreditsPerEpoch;
use dpp::version::PlatformVersion;
#[cfg(feature = "verify")]
use grovedb::{GroveDb, QueryItem, SizedQuery};
use std::collections::BTreeMap;

const STARTED_EPOCHS: u16 = 2;

fn started_epochs(version: &PlatformVersion) -> Drive {
    let drive = setup_drive_with_initial_state_structure(Some(version));
    let mut batch = GroveDbOpBatch::new();
    for index in 0..STARTED_EPOCHS {
        Epoch::new(index).unwrap().add_init_current_operations(
            1000,
            u64::from(index) + 1,
            50,
            1234,
            15,
            &mut batch,
        );
    }
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    drive
}

fn fund_archive(drive: &Drive) {
    let mut batch = GroveDbOpBatch::new();
    batch.push(add_update_archive_fee_distribution_pool_operation(777).unwrap());
    drive
        .grove_apply_batch(batch, false, None, &PlatformVersion::latest().drive)
        .unwrap();
}

#[test]
fn should_accept_only_direct_epoch_paths_under_pools() {
    let epoch = Epoch::new(1).unwrap();
    assert_eq!(epoch_key_from_path(&epoch.get_path_vec()), Some(&epoch.key));
    for path in [
        vec![],
        pools_vec_path(),
        archive_fee_distribution_pool_vec_path(),
        vec![vec![], epoch.key.to_vec()],
        epoch.get_proposers_path_vec(),
    ] {
        assert_eq!(epoch_key_from_path(&path), None);
    }
}

#[test]
fn should_read_epoch_infos_descending_past_genesis() {
    let version = PlatformVersion::latest();
    let drive = started_epochs(version);
    fund_archive(&drive);
    for (start, count, expected) in [(0, 2, vec![0]), (1, 5, vec![0, 1])] {
        let infos = drive
            .get_epochs_infos(start, count, false, None, version)
            .unwrap();
        assert_eq!(
            infos.iter().map(|info| info.index()).collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn should_read_protocol_versions_descending_past_genesis() {
    let version = PlatformVersion::latest();
    let drive = started_epochs(version);
    fund_archive(&drive);
    for (start, count, expected) in [(0, 2, vec![0]), (1, 5, vec![0, 1])] {
        let versions = drive
            .get_epochs_protocol_versions(start, Some(count), false, None, version)
            .unwrap();
        assert_eq!(versions.into_keys().collect::<Vec<_>>(), expected);
    }
}

#[test]
fn should_skip_root_items_ascending_past_started_epochs() {
    let version = PlatformVersion::latest();
    let drive = started_epochs(version);
    // A large enough limit reaches the root items after the preallocated future trees.
    let infos = drive
        .get_epochs_infos(0, 3000, true, None, version)
        .unwrap();
    assert_eq!(
        infos.iter().map(|info| info.index()).collect::<Vec<_>>(),
        [0, 1]
    );
    let versions = drive
        .get_epochs_protocol_versions(0, Some(3000), true, None, version)
        .unwrap();
    assert_eq!(versions.into_keys().collect::<Vec<_>>(), [0, 1]);
}

#[test]
fn should_reject_an_epoch_count_that_overflows_the_five_field_query_limit() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    assert!(matches!(
        drive.get_epochs_infos(0, u16::MAX / 5 + 1, true, None, version),
        Err(Error::Query(_))
    ));
}

#[test]
fn should_preserve_shipped_ascending_errors_on_root_items() {
    let version = PlatformVersion::get(15).unwrap();
    let drive = started_epochs(version);
    for error in [
        drive
            .get_epochs_infos(0, 3000, true, None, version)
            .unwrap_err(),
        drive
            .get_epochs_protocol_versions(0, Some(3000), true, None, version)
            .unwrap_err(),
    ] {
        assert!(
            matches!(error, Error::Drive(DriveError::CorruptedSerialization(message)) if message.contains("item has an invalid length"))
        );
    }
}

#[test]
fn should_create_archive_pool_once_and_preserve_its_balance() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(PlatformVersion::get(15).unwrap()));
    assert!(matches!(
        drive.get_archive_fees_from_distribution_pool(None, version),
        Err(Error::Drive(DriveError::CorruptedCodeExecution(
            "archive fee pool is missing"
        )))
    ));
    for _ in 0..2 {
        drive.insert_archive_fee_pool(None, version).unwrap();
        assert_eq!(
            drive
                .get_archive_fees_from_distribution_pool(None, version)
                .unwrap(),
            0
        );
    }
    fund_archive(&drive);
    drive.insert_archive_fee_pool(None, version).unwrap();
    assert_eq!(
        drive
            .get_archive_fees_from_distribution_pool(None, version)
            .unwrap(),
        777
    );
    assert!(add_update_archive_fee_distribution_pool_operation(u64::MAX).is_err());
}

#[test]
fn should_count_only_present_archive_credits_from_the_new_generation() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let epoch = Epoch::new(0).unwrap();
    assert_eq!(
        drive
            .get_epoch_archive_credits_for_distribution(&epoch, None, version)
            .unwrap(),
        0
    );
    let mut batch = GroveDbOpBatch::new();
    batch.push(epoch.update_storage_fee_pool_operation(2).unwrap());
    batch.push(epoch.update_processing_fee_pool_operation(3).unwrap());
    batch.add_insert(
        epoch.get_path_vec(),
        KEY_POOL_ARCHIVE_FEES.to_vec(),
        Element::new_sum_item(7),
    );
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();

    for (reader, expected) in [(PlatformVersion::get(15).unwrap(), 0), (version, 7)] {
        let credits = drive
            .get_epoch_total_credits_for_distribution(&epoch, None, reader)
            .unwrap();
        assert_eq!(credits.archive_pool_credits, expected);
        assert_eq!(credits.total_credits, 5 + expected);
    }
    let batch = GroveDbOpBatch::from_operations(vec![
        epoch.delete_archive_credits_for_distribution_operation()
    ]);
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    assert_eq!(
        drive
            .get_epoch_archive_credits_for_distribution(&epoch, None, version)
            .unwrap(),
        0
    );
}

#[test]
fn should_add_sparse_archive_shares_by_epoch_and_skip_zeros() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let transaction = drive.grove.start_transaction();
    let tx = Some(&transaction);
    let mut batch = GroveDbOpBatch::new();
    drive
        .add_update_epoch_archive_fee_pools_operations(
            &mut batch,
            SignedCreditsPerEpoch::default(),
            tx,
            version,
        )
        .unwrap();
    assert_eq!(batch.len(), 0);
    for (shares, expected) in [
        (
            vec![(1, 10), (3, 30), (5, 50), (6, 0)],
            vec![(1, 10), (3, 30), (5, 50)],
        ),
        (
            vec![(0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6), (6, 0)],
            vec![(0, 1), (1, 12), (2, 3), (3, 30), (4, 5), (5, 56)],
        ),
    ] {
        let mut batch = GroveDbOpBatch::new();
        let writes = shares.iter().filter(|(_, share)| *share != 0).count();
        drive
            .add_update_epoch_archive_fee_pools_operations(
                &mut batch,
                shares.into_iter().collect(),
                tx,
                version,
            )
            .unwrap();
        assert_eq!(batch.len(), writes);
        drive
            .grove_apply_batch(batch, false, tx, &version.drive)
            .unwrap();
        assert_eq!(
            drive
                .fetch_epoch_archive_fee_items(0, 6, tx, version)
                .unwrap(),
            BTreeMap::from_iter(expected)
        );
    }
}

#[test]
fn should_gate_archive_methods_on_the_active_protocol() {
    let drive = setup_drive_with_initial_state_structure(None);
    let epoch = Epoch::new(0).unwrap();
    let calls = |version: &PlatformVersion| {
        [
            drive
                .get_archive_fees_from_distribution_pool(None, version)
                .map(drop),
            drive
                .get_epoch_archive_credits_for_distribution(&epoch, None, version)
                .map(drop),
            drive
                .fetch_epoch_archive_fee_items(0, 0, None, version)
                .map(drop),
            drive.add_update_epoch_archive_fee_pools_operations(
                &mut GroveDbOpBatch::new(),
                [(0, 1)].into_iter().collect(),
                None,
                version,
            ),
        ]
    };
    let methods = [
        "get_archive_fees_from_distribution_pool",
        "get_epoch_archive_credits_for_distribution",
        "fetch_epoch_archive_fee_items",
        "add_update_epoch_archive_fee_pools_operations",
    ];
    for (result, expected_method) in calls(PlatformVersion::get(15).unwrap())
        .into_iter()
        .zip(methods)
    {
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::VersionNotActive { method, known_versions }))
                    if method == expected_method && known_versions == [0]
            ),
            "{expected_method}"
        );
    }
    for result in calls(PlatformVersion::latest()) {
        result.unwrap();
    }

    let mut unknown = PlatformVersion::latest().clone();
    let pools = &mut unknown.drive.methods.credit_pools;
    pools
        .archive_fee_distribution_pool
        .get_archive_fees_from_distribution_pool = Some(1);
    pools.epochs.get_epoch_archive_credits_for_distribution = Some(1);
    pools.epochs.fetch_epoch_archive_fee_items = Some(1);
    pools.epochs.add_update_epoch_archive_fee_pools_operations = Some(1);
    for (result, expected_method) in calls(&unknown).into_iter().zip(methods) {
        assert!(
            matches!(
                result,
                Err(Error::Drive(DriveError::UnknownVersionMismatch {
                    method, received: 1, known_versions
                })) if method == expected_method && known_versions == [0]
            ),
            "{expected_method}"
        );
    }
}

#[test]
fn should_leave_the_batch_unchanged_when_a_later_archive_share_is_negative() {
    let drive = setup_drive_with_initial_state_structure(None);
    let mut batch = GroveDbOpBatch::new();
    batch.push(add_update_archive_fee_distribution_pool_operation(7).unwrap());
    let original_len = batch.len();
    let result = drive.add_update_epoch_archive_fee_pools_operations(
        &mut batch,
        [(0, 1), (1, -1)].into_iter().collect(),
        None,
        PlatformVersion::latest(),
    );
    assert!(matches!(
        result,
        Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
    ));
    assert_eq!(batch.len(), original_len);
}

#[test]
fn should_name_archive_keys_in_batch_traces() {
    let batch = GroveDbOpBatch::from_operations(vec![
        add_update_archive_fee_distribution_pool_operation(7).unwrap(),
        Epoch::new(0)
            .unwrap()
            .delete_archive_credits_for_distribution_operation(),
    ]);
    let trace = batch.to_string();
    assert!(trace.contains("ArchiveFeePool(0x00)"));
    assert!(trace.contains("PoolArchiveFees(ascii:'a')"));
}

#[test]
fn should_reject_invalid_archive_balances_and_shares() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    let epoch = Epoch::new(0).unwrap();
    for bad in [Element::new_sum_item(-1), Element::new_item(vec![1])] {
        let mut batch = GroveDbOpBatch::new();
        batch.add_insert(pools_vec_path(), KEY_ARCHIVE_FEE_POOL.to_vec(), bad.clone());
        batch.add_insert(epoch.get_path_vec(), KEY_POOL_ARCHIVE_FEES.to_vec(), bad);
        drive
            .grove_apply_batch(batch, false, None, &version.drive)
            .unwrap();
        assert!(matches!(
            drive.get_archive_fees_from_distribution_pool(None, version),
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ));
        assert!(matches!(
            drive.get_epoch_archive_credits_for_distribution(&epoch, None, version),
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ));
        assert!(matches!(
            drive.fetch_epoch_archive_fee_items(0, 0, None, version),
            Err(Error::Drive(DriveError::CorruptedCodeExecution(_)))
        ));
        assert!(drive
            .add_update_epoch_archive_fee_pools_operations(
                &mut GroveDbOpBatch::new(),
                [(0, 1)].into_iter().collect(),
                None,
                version
            )
            .is_err());
    }
    let mut batch = GroveDbOpBatch::new();
    batch.add_insert(
        epoch.get_path_vec(),
        KEY_POOL_ARCHIVE_FEES.to_vec(),
        Element::new_sum_item(1),
    );
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    for (index, share) in [(1, -1), (u16::MAX, 1), (0, i64::MAX)] {
        assert!(drive
            .add_update_epoch_archive_fee_pools_operations(
                &mut GroveDbOpBatch::new(),
                [(index, share)].into_iter().collect(),
                None,
                version
            )
            .is_err());
    }
}

#[test]
fn should_keep_only_epoch_archive_items_across_root_key_boundaries() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    fund_archive(&drive);
    for first in [24_575, 27_391, 28_415, 29_183, 29_695] {
        let last = first + 1;
        let mut batch = GroveDbOpBatch::new();
        for index in [first, last] {
            Epoch::new(index)
                .unwrap()
                .add_init_empty_operations(&mut batch)
                .unwrap();
        }
        drive
            .grove_apply_batch(batch, false, None, &version.drive)
            .unwrap();
        assert!(drive
            .fetch_epoch_archive_fee_items(first, last, None, version)
            .unwrap()
            .is_empty());
        let mut batch = GroveDbOpBatch::new();
        drive
            .add_update_epoch_archive_fee_pools_operations(
                &mut batch,
                [(first, 4), (last, 9)].into_iter().collect(),
                None,
                version,
            )
            .unwrap();
        drive
            .grove_apply_batch(batch, false, None, &version.drive)
            .unwrap();
        assert_eq!(
            drive
                .fetch_epoch_archive_fee_items(first, last, None, version)
                .unwrap(),
            BTreeMap::from([(first, 4), (last, 9)])
        );
    }
}

#[test]
fn should_exclude_the_aggregate_from_epoch_ranges_and_storage_updates() {
    let version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(None);
    fund_archive(&drive);
    let mut batch = GroveDbOpBatch::new();
    for (index, credits) in [(24_575, 11), (24_576, 22)] {
        let epoch = Epoch::new(index).unwrap();
        epoch.add_init_empty_without_storage_operations(&mut batch);
        batch.push(epoch.update_storage_fee_pool_operation(credits).unwrap());
    }
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    let mut query = Query::new();
    query.insert_range_inclusive(vec![1, 0]..=vec![255, 255]);
    let (results, _) = drive
        .grove_get_raw_path_query(
            &PathQuery::new_unsized(pools_vec_path(), query),
            None,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &version.drive,
        )
        .unwrap();
    let keys = results.to_key_elements();
    assert!(keys.iter().any(|(key, _)| key == &[1, 0]));
    assert!(!keys.iter().any(|(key, _)| key == KEY_ARCHIVE_FEE_POOL));

    let mut batch = GroveDbOpBatch::new();
    drive
        .add_update_epoch_storage_fee_pools_sequence_operations(
            &mut batch,
            [(24_575, 1), (24_576, 2)].into_iter().collect(),
            None,
            version,
        )
        .unwrap();
    drive
        .grove_apply_batch(batch, false, None, &version.drive)
        .unwrap();
    for (index, expected) in [(24_575, 12), (24_576, 24)] {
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
}

#[cfg(feature = "verify")]
#[test]
fn should_bound_the_epoch_zero_proof_above_the_aggregate() {
    let version = PlatformVersion::latest();
    let drive = started_epochs(version);
    fund_archive(&drive);
    let proof = drive
        .prove_epochs_infos(0, 2, false, None, version)
        .unwrap();
    // Inspect the proved rows before Drive groups them into epochs.
    let mut fields = Query::new();
    fields.insert_keys(vec![
        KEY_START_TIME.to_vec(),
        KEY_START_BLOCK_HEIGHT.to_vec(),
        KEY_START_BLOCK_CORE_HEIGHT.to_vec(),
        KEY_FEE_MULTIPLIER.to_vec(),
        KEY_PROTOCOL_VERSION.to_vec(),
    ]);
    let mut epochs = Query::new_single_query_item(QueryItem::RangeInclusive(
        encode_epoch_index_key(0).unwrap().to_vec()..=encode_epoch_index_key(0).unwrap().to_vec(),
    ));
    epochs.left_to_right = false;
    epochs.set_subquery(fields);
    let query = PathQuery::new(pools_vec_path(), SizedQuery::new(epochs, Some(10), None));
    assert_eq!(epoch_infos_query(0, 2, false).unwrap(), query);
    let (root, rows) = GroveDb::verify_query(&proof, &query, &version.drive.grove_version).unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows
        .iter()
        .all(|(path, _, _)| epoch_key_from_path(path).is_some()));
    let (verified_root, infos) =
        Drive::verify_epoch_infos(&proof, 1, Some(0), 2, false, version).unwrap();
    assert_eq!(verified_root, root);

    let previous = PlatformVersion::get(15).unwrap();
    let previous_proof = drive
        .prove_epochs_infos(0, 2, false, None, previous)
        .unwrap();
    let mut previous_query = query;
    previous_query.query.query.items = vec![QueryItem::RangeToInclusive(
        ..=encode_epoch_index_key(0).unwrap().to_vec(),
    )];
    let (_, previous_rows) = GroveDb::verify_query(
        &previous_proof,
        &previous_query,
        &previous.drive.grove_version,
    )
    .unwrap();
    assert!(previous_rows.contains(&(
        pools_vec_path(),
        KEY_ARCHIVE_FEE_POOL.to_vec(),
        Some(Element::new_sum_item(777))
    )));
    assert_eq!(
        Drive::verify_epoch_infos(&previous_proof, 1, Some(0), 2, false, previous)
            .unwrap()
            .1,
        infos
    );
    assert_eq!(
        infos,
        drive.get_epochs_infos(0, 2, false, None, version).unwrap()
    );
    assert_eq!(
        infos.iter().map(|info| info.index()).collect::<Vec<_>>(),
        [0]
    );
}

#[test]
fn should_never_displace_an_epoch_with_the_aggregate() {
    let version = PlatformVersion::latest();
    let without_pool = started_epochs(PlatformVersion::get(15).unwrap());
    let with_pool = started_epochs(version);
    fund_archive(&with_pool);
    let last = STARTED_EPOCHS - 1;
    for count in 1..=STARTED_EPOCHS {
        // Descending queries select the newest epochs, returned in key order.
        let expected = (STARTED_EPOCHS - count..STARTED_EPOCHS).collect::<Vec<_>>();
        let read = |drive: &Drive| {
            let infos = drive
                .get_epochs_infos(last, count, false, None, version)
                .unwrap();
            let versions = drive
                .get_epochs_protocol_versions(last, Some(count), false, None, version)
                .unwrap();
            assert_eq!(
                infos.iter().map(|info| info.index()).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(versions.keys().copied().collect::<Vec<_>>(), expected);
            (infos, versions)
        };
        assert_eq!(read(&with_pool), read(&without_pool));
    }
}
