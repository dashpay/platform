//! Released clients verify `getEpochsInfo` proofs with the query protocol versions 1 to 15
//! select, whatever version the network runs. These tests hold the latest prover to that
//! format, and record where it returns less than the unproved read.

use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_START_TIME;
use crate::drive::credit_pools::epochs::epochs_root_tree_key_constants::{
    KEY_LIFETIME_STORAGE_FEE_POOLS, KEY_PENDING_EPOCH_REFUNDS, KEY_STORAGE_FEE_POOL,
    KEY_UNPAID_EPOCH_INDEX,
};
use crate::drive::credit_pools::epochs::operations_factory::EpochOperations;
use crate::drive::credit_pools::operations::add_update_archive_fee_distribution_pool_operation;
use crate::drive::credit_pools::pools_vec_path;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
use crate::util::batch::GroveDbOpBatch;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::epoch::{Epoch, EpochIndex, EPOCH_KEY_OFFSET, MAX_EPOCH};
use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0Getters;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dpp::block::finalized_epoch_info::v0::FinalizedEpochInfoV0;
use dpp::block::finalized_epoch_info::v1::FinalizedEpochInfoV1;
use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
use dpp::version::{PlatformVersion, ALL_VERSIONS};
use grovedb::Element;

/// The newest epoch tree of the initial state structure.
const LAST_INITIAL_EPOCH: EpochIndex = 1999;

/// The last protocol version before the pool root keys were kept out of epoch reads.
fn previous() -> &'static PlatformVersion {
    PlatformVersion::get(15).unwrap()
}

fn all_versions() -> impl Iterator<Item = &'static PlatformVersion> {
    ALL_VERSIONS.map(|version| PlatformVersion::get(version).unwrap())
}

/// The first epoch stored after each one-byte root key that sorts between two epochs.
fn epochs_after_pool_keys() -> [EpochIndex; 4] {
    [
        KEY_LIFETIME_STORAGE_FEE_POOLS,
        KEY_PENDING_EPOCH_REFUNDS,
        KEY_STORAGE_FEE_POOL,
        KEY_UNPAID_EPOCH_INDEX,
    ]
    .map(|[key]| u16::from_be_bytes([*key, 0]) - EPOCH_KEY_OFFSET)
}

fn apply(drive: &Drive, batch: GroveDbOpBatch) {
    drive
        .grove_apply_batch(batch, false, None, &PlatformVersion::latest().drive)
        .unwrap();
}

/// Creates the missing trees of `epochs`, each with its storage fee item.
fn create_epoch_trees(drive: &Drive, epochs: impl IntoIterator<Item = EpochIndex>) {
    let mut batch = GroveDbOpBatch::new();
    for index in epochs {
        let epoch = Epoch::new(index).unwrap();
        if !drive
            .has_epoch_tree_exists(&epoch, None, PlatformVersion::latest())
            .unwrap()
        {
            epoch.add_init_empty_operations(&mut batch).unwrap();
        }
    }
    apply(drive, batch);
}

/// Writes the five queried fields of `epochs`, whose trees exist.
fn start_epochs(drive: &Drive, epochs: impl IntoIterator<Item = EpochIndex>) {
    let mut batch = GroveDbOpBatch::new();
    for index in epochs {
        Epoch::new(index).unwrap().add_init_current_operations(
            1000,
            u64::from(index) + 1,
            50,
            1234,
            15,
            &mut batch,
        );
    }
    apply(drive, batch);
}

/// The initial state structure of `version`, with epochs `0..=current` started.
fn drive_in_epoch(current: EpochIndex, version: &PlatformVersion) -> Drive {
    let drive = setup_drive_with_initial_state_structure(Some(version));
    start_epochs(&drive, 0..=current);
    drive
}

/// The trees a chain has in epoch `current`: the farthest one is still empty, and the next
/// epoch already holds the protocol version it will run.
fn running_chain_in_epoch(current: EpochIndex) -> (Drive, EpochIndex) {
    let drive = drive_in_epoch(current, PlatformVersion::latest());
    let last = LAST_INITIAL_EPOCH + 1 + current;
    create_epoch_trees(&drive, LAST_INITIAL_EPOCH + 1..last);
    let mut batch = GroveDbOpBatch::new();
    Epoch::new(last)
        .unwrap()
        .add_init_empty_without_storage_operations(&mut batch);
    batch.push(
        Epoch::new(current + 1)
            .unwrap()
            .update_protocol_version_operation(15),
    );
    apply(&drive, batch);
    (drive, last)
}

fn fund_archive_pool(drive: &Drive) {
    let mut batch = GroveDbOpBatch::new();
    batch.push(add_update_archive_fee_distribution_pool_operation(777).unwrap());
    apply(drive, batch);
}

fn root(drive: &Drive) -> [u8; 32] {
    drive
        .grove
        .root_hash(None, &PlatformVersion::latest().drive.grove_version)
        .unwrap()
        .unwrap()
}

fn indices(infos: &[ExtendedEpochInfo]) -> Vec<EpochIndex> {
    infos.iter().map(|info| info.index()).collect()
}

/// What `prover` proves, verified by every version in `verifiers` against the root of `drive`,
/// in the order the request asks for. They all have to return the same epochs: the versions
/// before 16 list them oldest first in both directions.
fn proved_epochs<'a>(
    drive: &Drive,
    (start, count, ascending): (EpochIndex, u16, bool),
    prover: &PlatformVersion,
    verifiers: impl IntoIterator<Item = &'a PlatformVersion>,
) -> Vec<ExtendedEpochInfo> {
    let root = root(drive);
    let proof = drive
        .prove_epochs_infos(start, count, ascending, None, prover)
        .unwrap();
    let mut answer = None;
    for verifier in verifiers {
        let context = format!(
            "from {start}, count {count}, ascending {ascending}, proved at {}, verified at {}",
            prover.protocol_version, verifier.protocol_version
        );
        let (verified_root, mut infos) =
            Drive::verify_epoch_infos(&proof, 0, Some(start), count, ascending, verifier)
                .unwrap_or_else(|error| panic!("{context}: {error}"));
        assert_eq!(verified_root, root, "{context}");
        if !ascending && verifier.protocol_version < 16 {
            infos.reverse();
        }
        assert_eq!(
            answer.get_or_insert_with(|| infos.clone()),
            &infos,
            "{context}"
        );
    }
    answer.expect("at least one verifier")
}

/// The latest proof of `request` verifies at every protocol version, as the unproved read.
fn assert_every_version_verifies(drive: &Drive, request: (EpochIndex, u16, bool)) {
    let latest = PlatformVersion::latest();
    let (start, count, ascending) = request;
    assert_eq!(
        proved_epochs(drive, request, latest, all_versions()),
        drive
            .get_epochs_infos(start, count, ascending, None, latest)
            .unwrap(),
        "{request:?}"
    );
}

#[test]
fn should_verify_the_latest_epoch_proof_at_every_protocol_version() {
    let drive = drive_in_epoch(29, PlatformVersion::latest());
    for funded in [false, true] {
        if funded {
            fund_archive_pool(&drive);
        }
        for start in [0, 1, 3, 4, 9, 29] {
            for count in [1, 2, 5, 20, 100] {
                assert_every_version_verifies(&drive, (start, count, false));
            }
        }
    }
}

/// The initial trees hold `5 * 400` epochs, so a count of 400 is the last one whose limit
/// ends before the root keys above them.
#[test]
fn should_verify_the_latest_ascending_epoch_proof_past_the_initial_epoch_trees() {
    let drive = drive_in_epoch(29, PlatformVersion::latest());
    for count in [399, 400, 401] {
        assert_every_version_verifies(&drive, (0, count, true));
    }
}

#[test]
fn should_verify_the_latest_ascending_epoch_proof_past_the_trees_of_a_running_chain() {
    let (drive, last) = running_chain_in_epoch(5);
    // 2,006 trees from epoch 0, on both sides of a limit of five for each epoch.
    for count in [401, 402] {
        assert_every_version_verifies(&drive, (0, count, true));
    }
    // Six, five, four and one trees are left for the limit of five of a single epoch.
    for start in [last - 5, last - 4, last - 3, last] {
        assert_every_version_verifies(&drive, (start, 1, true));
    }
    assert_every_version_verifies(&drive, (last, 2, true));
}

/// A network that has not activated the latest version and one that has give every client the
/// same answer.
#[test]
fn should_prove_the_same_epochs_before_and_after_activation() {
    let latest = PlatformVersion::latest();
    let verifiers = [PlatformVersion::get(14).unwrap(), previous(), latest];
    let before = drive_in_epoch(29, previous());
    let after = drive_in_epoch(29, latest);
    for ascending in [true, false] {
        for start in [0, 1, 4, 9, 28, 29, 30] {
            for count in [1, 2, 6, 20, 100] {
                let request = (start, count, ascending);
                assert_eq!(
                    proved_epochs(&before, request, previous(), verifiers),
                    proved_epochs(&after, request, latest, verifiers),
                    "{request:?}"
                );
            }
        }
    }
}

/// A descending read from `start` passes `start + 1` epoch trees, which the limit of five for
/// each requested epoch can end before, at or after the last of them.
#[test]
fn should_verify_descending_epoch_proofs_on_both_sides_of_the_limit() {
    let drive = drive_in_epoch(29, PlatformVersion::latest());
    for count in [1u16, 2, 5] {
        for trees in [5 * count - 1, 5 * count, 5 * count + 1] {
            assert_every_version_verifies(&drive, (trees - 1, count, false));
        }
    }
}

#[test]
fn should_verify_epoch_proofs_from_the_highest_epoch() {
    let drive = drive_in_epoch(29, PlatformVersion::latest());
    for ascending in [true, false] {
        // Three is how many epochs a client asks for to confirm the epoch before a key prefix.
        for count in [1, 2, 3] {
            assert_every_version_verifies(&drive, (MAX_EPOCH, count, ascending));
        }
    }
    assert!(proved_epochs(
        &drive,
        (MAX_EPOCH, 3, true),
        PlatformVersion::latest(),
        all_versions()
    )
    .is_empty());
}

/// A one-byte root key between two epochs takes a row of the proof's limit, so the second
/// epoch of the page misses a field and is left out. The unproved read skips the key.
#[test]
fn should_prove_one_epoch_less_for_a_page_across_a_pool_key() {
    let latest = PlatformVersion::latest();
    for upper in epochs_after_pool_keys() {
        let lower = upper - 1;
        let drive = setup_drive_with_initial_state_structure(Some(latest));
        create_epoch_trees(&drive, [lower, upper]);
        start_epochs(&drive, [lower, upper]);
        for (start, ascending, read) in [
            (lower, true, [lower, upper]),
            (upper, false, [upper, lower]),
        ] {
            for prover in [previous(), latest] {
                assert_eq!(
                    indices(&proved_epochs(
                        &drive,
                        (start, 2, ascending),
                        prover,
                        [previous(), latest]
                    )),
                    [start]
                );
            }
            assert_eq!(
                indices(
                    &drive
                        .get_epochs_infos(start, 2, ascending, None, latest)
                        .unwrap()
                ),
                read
            );
        }
    }
}

/// Before the epoch after a one-byte root key starts, a client that asks for its candidate and
/// one more epoch sees only the candidate. After it starts the answer to that request is the
/// same, so it takes a third epoch in the limit to see the change.
#[test]
fn should_show_a_started_epoch_after_a_pool_key_only_to_a_request_for_three() {
    let latest = PlatformVersion::latest();
    for next in epochs_after_pool_keys() {
        let candidate = next - 1;
        let drive = setup_drive_with_initial_state_structure(Some(latest));
        create_epoch_trees(&drive, candidate..candidate + 20);
        start_epochs(&drive, [candidate]);
        let mut batch = GroveDbOpBatch::new();
        batch.push(
            Epoch::new(next)
                .unwrap()
                .update_protocol_version_operation(15),
        );
        apply(&drive, batch);
        let confirm = |count| {
            indices(&proved_epochs(
                &drive,
                (candidate, count, true),
                latest,
                all_versions(),
            ))
        };
        assert_eq!(confirm(2), [candidate]);
        assert_eq!(confirm(3), [candidate]);

        start_epochs(&drive, [next]);
        assert_eq!(confirm(2), [candidate]);
        assert_eq!(confirm(3), [candidate, next]);
    }
}

#[test]
fn should_ignore_root_keys_below_the_first_epoch() {
    let latest = PlatformVersion::latest();
    let drive = drive_in_epoch(0, latest);
    fund_archive_pool(&drive);
    let mut batch = GroveDbOpBatch::new();
    for key in [vec![0x00, 0x01], vec![0x00, 0xff]] {
        batch.add_insert(pools_vec_path(), key, Element::new_sum_item(41));
    }
    batch.add_insert_empty_sum_tree(pools_vec_path(), vec![0x01]);
    apply(&drive, batch);
    let mut tree_path = pools_vec_path();
    tree_path.push(vec![0x01]);
    let mut batch = GroveDbOpBatch::new();
    batch.add_insert(tree_path, b"z".to_vec(), Element::new_item(vec![7]));
    apply(&drive, batch);

    // Epoch 0 takes five of the ten rows, so the walk goes on through every key below it.
    let request = (0, 2, false);
    assert_every_version_verifies(&drive, request);
    assert_eq!(
        indices(&proved_epochs(&drive, request, latest, all_versions())),
        [0]
    );
}

/// The released verifier takes a queried field directly under any root tree for an epoch's, so
/// a tree below the first epoch must not hold one.
#[test]
fn should_refuse_an_epoch_field_in_a_root_tree_below_the_first_epoch() {
    let latest = PlatformVersion::latest();
    let drive = drive_in_epoch(0, latest);
    let mut batch = GroveDbOpBatch::new();
    batch.add_insert_empty_sum_tree(pools_vec_path(), vec![0x01]);
    apply(&drive, batch);
    let mut tree_path = pools_vec_path();
    tree_path.push(vec![0x01]);
    let mut batch = GroveDbOpBatch::new();
    batch.add_insert(
        tree_path,
        KEY_START_TIME.to_vec(),
        Element::new_item(vec![7; 8]),
    );
    apply(&drive, batch);

    let proof = drive.prove_epochs_infos(0, 2, false, None, latest).unwrap();
    for verifier in all_versions() {
        let result = Drive::verify_epoch_infos(&proof, 0, Some(0), 2, false, verifier);
        assert!(
            matches!(result, Err(Error::Proof(ProofError::CorruptedProof(_)))),
            "verified at {}: {result:?}",
            verifier.protocol_version
        );
    }
}

fn finalized_v0(index: EpochIndex) -> FinalizedEpochInfo {
    FinalizedEpochInfo::V0(FinalizedEpochInfoV0 {
        first_block_time: 1234,
        first_block_height: u64::from(index),
        total_blocks_in_epoch: 10,
        first_core_block_height: 50,
        next_epoch_start_core_block_height: 60,
        total_processing_fees: 1,
        total_distributed_storage_fees: 2,
        total_created_storage_fees: 3,
        core_block_rewards: 4,
        block_proposers: Default::default(),
        fee_multiplier_permille: 1000,
        protocol_version: 15,
    })
}

fn finalized_v1(index: EpochIndex, protocol_version: u32, archive_fees: u64) -> FinalizedEpochInfo {
    FinalizedEpochInfo::V1(FinalizedEpochInfoV1 {
        first_block_time: 1234,
        first_block_height: u64::from(index),
        total_blocks_in_epoch: 10,
        first_core_block_height: 50,
        next_epoch_start_core_block_height: 60,
        total_processing_fees: 1,
        total_distributed_storage_fees: 2,
        total_created_storage_fees: 3,
        core_block_rewards: 4,
        block_proposers: Default::default(),
        fee_multiplier_permille: 1000,
        protocol_version,
        total_distributed_archive_fees: archive_fees,
        total_created_archive_fees: archive_fees,
    })
}

fn finalize(drive: &Drive, records: impl IntoIterator<Item = (EpochIndex, FinalizedEpochInfo)>) {
    let mut batch = GroveDbOpBatch::new();
    for (index, record) in records {
        batch.push(
            drive
                .add_epoch_final_info_operation(
                    &Epoch::new(index).unwrap(),
                    record,
                    PlatformVersion::latest(),
                )
                .unwrap(),
        );
    }
    apply(drive, batch);
}

/// Every record a payout can have written, over the epochs on either side of a key prefix:
/// proved epochs come in ascending order, unproved ones in the order of the request.
#[test]
fn should_read_every_kind_of_finalized_record_with_and_without_a_proof() {
    let latest = PlatformVersion::latest();
    let (low, high) = (255, 256);
    let current = latest.protocol_version;
    for records in [
        [finalized_v0(low), finalized_v0(high)],
        [
            finalized_v1(low, current, 0),
            finalized_v1(high, current, 0),
        ],
        [
            finalized_v1(low, current, 9),
            finalized_v1(high, current, 9),
        ],
        // Epochs that ran at protocol version 15 and were paid at a later one.
        [finalized_v1(low, 15, 0), finalized_v1(high, 15, 9)],
        [finalized_v0(low), finalized_v1(high, current, 9)],
    ] {
        let drive = setup_drive_with_initial_state_structure(Some(latest));
        finalize(&drive, [low, high].into_iter().zip(records.clone()));
        let record = |index: EpochIndex| (index, records[usize::from(index - low)].clone());
        for (start, include_start, end, include_end, expected) in [
            (low, true, high, true, vec![low, high]),
            (low, true, high, false, vec![low]),
            (low, false, high, true, vec![high]),
            (low, false, high, false, vec![]),
            (high, true, low, true, vec![high, low]),
            (high, true, low, false, vec![high]),
            (high, false, low, true, vec![low]),
            (high, false, low, false, vec![]),
        ] {
            let unproved: Vec<_> = drive
                .get_finalized_epoch_infos(
                    start,
                    include_start,
                    end,
                    include_end,
                    100,
                    None,
                    latest,
                )
                .unwrap();
            assert_eq!(
                unproved,
                expected.iter().copied().map(record).collect::<Vec<_>>()
            );

            let proof = drive
                .prove_finalized_epoch_infos(start, include_start, end, include_end, None, latest)
                .unwrap();
            let (verified_root, proved) = Drive::verify_finalized_epoch_infos(
                &proof,
                start,
                include_start,
                end,
                include_end,
                latest,
            )
            .unwrap();
            assert_eq!(verified_root, root(&drive));
            let mut ascending = expected;
            ascending.sort();
            assert_eq!(
                proved,
                ascending.into_iter().map(record).collect::<Vec<_>>()
            );
        }
    }
}

/// A one-byte root key between the epochs of a page as long as the limit takes none of its
/// rows.
#[test]
fn should_prove_a_full_page_of_finalized_epochs_across_a_pool_key() {
    let latest = PlatformVersion::latest();
    let limit = latest.drive_abci.query.max_returned_elements;
    let [upper, ..] = epochs_after_pool_keys();
    let first = upper - limit / 2;
    let drive = setup_drive_with_initial_state_structure(Some(latest));
    create_epoch_trees(&drive, first..first + limit);
    finalize(
        &drive,
        (first..first + limit).map(|index| (index, finalized_v0(index))),
    );
    for length in [limit - 1, limit] {
        let last = first + length - 1;
        let proof = drive
            .prove_finalized_epoch_infos(first, true, last, true, None, latest)
            .unwrap();
        let (verified_root, proved) =
            Drive::verify_finalized_epoch_infos(&proof, first, true, last, true, latest).unwrap();
        assert_eq!(verified_root, root(&drive));
        assert_eq!(
            proved
                .into_iter()
                .map(|(index, _)| index)
                .collect::<Vec<_>>(),
            (first..=last).collect::<Vec<_>>()
        );
    }
}
