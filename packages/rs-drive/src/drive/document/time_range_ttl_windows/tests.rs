use crate::drive::document::cost::{document_create_cost, CostAssumptions};
use crate::drive::document::time_range_ttl_windows::fixtures::{
    apply_contract, count_trees_below, create_document, grids_of, schedule_cost_of_drops,
    windowed_contract, windowed_document, OVERLAP,
};
use crate::drive::document::time_range_ttl_windows::paths::{
    time_range_ttl_windows_path, time_range_ttl_windows_path_vec, TimeRangeTtlWindowEntry,
};
use crate::drive::document::time_range_ttl_windows::DrainedTimeRangeWindows;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::batch::drive_op_batch::DocumentOperationType;
use crate::util::batch::DriveOperation;
use crate::util::object_size_info::DocumentInfo::{DocumentOwnedInfo, DocumentRefInfo};
use crate::util::object_size_info::{
    DataContractInfo, DocumentAndContractInfo, DocumentTypeInfo, OwnedDocumentInfo,
};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::DataContractFactory;
use dpp::document::{Document, DocumentV0Getters, DocumentV0Setters};
use dpp::fee::Credits;
use dpp::platform_value::{platform_value, Identifier, Value};
use dpp::prelude::DataContract;
use dpp::version::PlatformVersion;
use grovedb::query_result_type::QueryResultType;
use grovedb::{Element, PathQuery, Query, SizedQuery, TransactionArg};

const SECOND: u64 = 1_000;
/// When the backlog of the tests below is written.
const FILLED_AT: u64 = 1_000_000 * SECOND;
/// A time by which every window written at `FILLED_AT` has expired.
const LATER: u64 = FILLED_AT + 10 * OVERLAP * SECOND;

/// The entries of the queue of windows, oldest first.
fn queued_windows(
    drive: &Drive,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Vec<TimeRangeTtlWindowEntry> {
    let mut all = Query::new();
    all.insert_all();
    let path_query = PathQuery::new(
        time_range_ttl_windows_path_vec(),
        SizedQuery::new(all, None, None),
    );
    let (results, _) = drive
        .grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )
        .expect("the queue is read");
    results
        .to_key_elements()
        .into_iter()
        .map(|(key, element)| {
            let methods = &platform_version.drive.methods.document.time_range_ttl;
            let Element::Item(value, None) = element else {
                panic!("an entry is an item without flags");
            };
            // From protocol version 18 it tells how long the windows of its grid live.
            let told = usize::from(methods.add_time_range_ttl_write_operations == Some(1));
            assert_eq!(value.len(), told * 8);
            TimeRangeTtlWindowEntry::from_key(&key).expect("a queue key names a grid")
        })
        .collect()
}

/// A drive at `platform_version` holding `contract` and one document for each of `groups`
/// groups, all created at `FILLED_AT`.
fn drive_with_backlog(
    contract: &DataContract,
    groups: u64,
    platform_version: &PlatformVersion,
) -> Drive {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, contract, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    for group in 0..groups {
        let document = windowed_document(document_type, 1, FILLED_AT, &format!("group{group:03}"));
        create_document(&drive, contract, &document, true, None, platform_version);
    }
    drive
}

/// The path of the only grid of `contract`.
fn grid_path(contract: &DataContract) -> Vec<Vec<u8>> {
    let document_type = contract.document_type_for_name("post").expect("post");
    let grids = grids_of(contract, document_type.index_structure());
    let (_, _, path) = grids.first().expect("one grid");
    path.clone()
}

/// The removal a creation of `document` prepays.
fn prepaid_removal(
    drive: &Drive,
    contract: &DataContract,
    document: &Document,
    estimate: bool,
    platform_version: &PlatformVersion,
) -> Credits {
    let transaction = drive.grove.start_transaction();
    let mut estimated_layers = estimate.then(Default::default);
    let operations = drive
        .add_document_for_contract_operations(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((
                        document,
                        StorageFlags::optional_default_as_cow(),
                    )),
                    owner_id: None,
                },
                contract,
                document_type: contract.document_type_for_name("post").expect("post"),
            },
            false,
            &BlockInfo {
                time_ms: document.created_at().expect("created at"),
                ..Default::default()
            },
            &mut None,
            &mut estimated_layers,
            Some(&transaction),
            platform_version,
        )
        .expect("the operations are built");
    operations
        .into_iter()
        .map(|operation| match operation {
            LowLevelDriveOperation::PreCalculatedFeeResult(fee) => fee.processing_fee,
            _ => 0,
        })
        .sum()
}

fn block_at(time_ms: u64) -> BlockInfo {
    BlockInfo {
        time_ms,
        ..Default::default()
    }
}

#[test]
fn should_drop_no_expired_tree_in_a_write() {
    let platform_version = PlatformVersion::latest();
    let contract = windowed_contract(41, 1, 1, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = drive_with_backlog(&contract, 40, platform_version);
    let path = grid_path(&contract);

    let before = count_trees_below(&drive, &path, None, platform_version);
    // 24 windows, each with the tree of the indexed property and, for each of the 40
    // groups, a value tree and its reference tree.
    assert_eq!(before, OVERLAP * (2 + 40 * 2));

    let document = windowed_document(document_type, 2, LATER, "fresh");
    create_document(&drive, &contract, &document, true, None, platform_version);

    let after = count_trees_below(&drive, &path, None, platform_version);
    assert_eq!(
        after,
        before + 4 * OVERLAP,
        "the write adds its own trees and removes none of the expired ones"
    );
}

#[test]
fn should_queue_one_entry_for_each_window_a_write_creates() {
    let platform_version = PlatformVersion::latest();
    let contract = windowed_contract(42, 1, 1, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = drive_with_backlog(&contract, 1, platform_version);

    let queued = queued_windows(&drive, None, platform_version);
    // The grid has a step of one second, 24 windows hold a time, and each lives 24 seconds.
    let expected: Vec<TimeRangeTtlWindowEntry> = (0..OVERLAP)
        .map(|window| TimeRangeTtlWindowEntry {
            expires_at_ms: FILLED_AT - (OVERLAP - 1 - window) * SECOND + OVERLAP * SECOND,
            contract_id: contract.id().to_buffer(),
            document_type_name: "post".to_string(),
            grid_level_key: b"$createdAt#24#1".to_vec(),
        })
        .collect();
    assert_eq!(queued, expected);

    // A second document in the same windows creates none, in a new group or an old one.
    for tag in ["another", "group000"] {
        let document = windowed_document(document_type, 3, FILLED_AT, tag);
        create_document(&drive, &contract, &document, true, None, platform_version);
    }
    assert_eq!(queued_windows(&drive, None, platform_version), expected);

    // One second later a document is in one new window.
    let document = windowed_document(document_type, 4, FILLED_AT + SECOND, "group000");
    create_document(&drive, &contract, &document, true, None, platform_version);
    assert_eq!(
        queued_windows(&drive, None, platform_version).len() as u64,
        OVERLAP + 1
    );
}

#[test]
fn should_queue_the_windows_a_change_moves_a_document_into() {
    let platform_version = PlatformVersion::latest();
    let contract = windowed_contract(43, 1, 1, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, &contract, platform_version);
    let mut document = windowed_document(document_type, 1, FILLED_AT, "moving");
    create_document(&drive, &contract, &document, true, None, platform_version);
    assert_eq!(
        queued_windows(&drive, None, platform_version).len() as u64,
        OVERLAP
    );

    // The timestamp moves to 24 windows the document was in none of.
    let moved_to = FILLED_AT + 100 * SECOND;
    document.set_created_at(Some(moved_to));
    document.set_revision(Some(2));
    drive
        .update_document_for_contract(
            &document,
            &contract,
            document_type,
            None,
            block_at(moved_to),
            true,
            None,
            None,
            platform_version,
        )
        .expect("the document is changed");

    let queued = queued_windows(&drive, None, platform_version);
    assert_eq!(queued.len() as u64, 2 * OVERLAP);
    assert_eq!(
        queued.last().expect("entries").expires_at_ms,
        moved_to + OVERLAP * SECOND
    );
}

#[test]
fn should_queue_a_window_once_when_two_indexes_share_its_grid() {
    let platform_version = PlatformVersion::latest();
    let contract = DataContractFactory::new(platform_version.protocol_version)
        .expect("factory")
        .create_with_value_config(
            Identifier::from([51; 32]),
            0,
            platform_value!({"post": {
                "type": "object",
                "properties": {
                    "g0p0": {"type": "string", "maxLength": 20, "position": 0},
                    "g1p0": {"type": "string", "maxLength": 20, "position": 1},
                },
                "required": ["$createdAt", "g0p0", "g1p0"],
                "indices": [
                    {"name": "byFirst", "properties": [{"$createdAt": "asc"}, {"g0p0": "asc"}],
                        "timeRange": {"on": "$createdAt", "range": 2, "step": 1, "ttl": 2}},
                    {"name": "bySecond", "properties": [{"$createdAt": "asc"}, {"g1p0": "asc"}],
                        "timeRange": {"on": "$createdAt", "range": 2, "step": 1, "ttl": 2}},
                ],
                "additionalProperties": false,
            }}),
            None,
            None,
        )
        .expect("the contract is valid")
        .data_contract_owned();
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, &contract, platform_version);

    // Two windows hold the document, each one tree both indexes write under.
    let mut document = windowed_document(document_type, 1, FILLED_AT, "shared");
    create_document(&drive, &contract, &document, true, None, platform_version);
    assert_eq!(queued_windows(&drive, None, platform_version).len(), 2);

    // A change to two other windows queues those two, once each.
    let moved_to = FILLED_AT + 100 * SECOND;
    document.set_created_at(Some(moved_to));
    document.set_revision(Some(2));
    drive
        .update_document_for_contract(
            &document,
            &contract,
            document_type,
            None,
            block_at(moved_to),
            true,
            None,
            None,
            platform_version,
        )
        .expect("the document is changed");
    let queued = queued_windows(&drive, None, platform_version);
    assert_eq!(queued.len(), 4);
    assert!(queued
        .iter()
        .all(|entry| entry.grid_level_key == b"$createdAt#2#1"));
}

/// Two indexes over one grid share the level of a property below its windows, and one of them
/// leaves out a document without its last property.
#[test]
fn should_let_indexes_that_share_a_window_see_each_others_operations() {
    let platform_version = PlatformVersion::latest();
    let text =
        |position: u32| platform_value!({"type": "string", "maxLength": 20, "position": position});
    let window = || platform_value!({"on": "$createdAt", "range": 2, "step": 1, "ttl": 2});
    let contract = DataContractFactory::new(platform_version.protocol_version)
        .expect("factory")
        .create_with_value_config(
            Identifier::from([52; 32]),
            0,
            platform_value!({"post": {
                "type": "object",
                "properties": {"group": text(0), "raw": text(1), "note": text(2)},
                "required": ["$createdAt"],
                "indices": [
                    {"name": "byNote", "timeRange": window(), "skipIfAbsent": true, "properties":
                        [{"$createdAt": "asc"}, {"group": "asc"}, {"note": "asc"}]},
                    {"name": "byRaw", "timeRange": window(), "properties":
                        [{"$createdAt": "asc"}, {"group": "asc"}, {"raw": "asc"}]},
                ],
                "additionalProperties": false,
            }}),
            None,
            None,
        )
        .expect("the contract is valid")
        .data_contract_owned();
    let document_type = contract.document_type_for_name("post").expect("post");
    let mut before = windowed_document(document_type, 1, FILLED_AT, "first");
    before.properties_mut().remove("note");

    // The change enters `byNote` and moves to another group, in the same windows or in others
    for moved_to in [FILLED_AT, FILLED_AT + 100 * SECOND] {
        let mut after = windowed_document(document_type, 1, FILLED_AT, "second");
        after.set_id(before.id());
        after.properties_mut().remove("raw");
        after.set_created_at(Some(moved_to));
        after.set_revision(Some(2));

        let changed = setup_drive_with_initial_state_structure(Some(platform_version));
        apply_contract(&changed, &contract, platform_version);
        create_document(&changed, &contract, &before, true, None, platform_version);
        let transaction = changed.grove.start_transaction();
        let operations = changed
            .update_document_for_contract_operations(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentRefInfo((
                            &after,
                            StorageFlags::optional_default_as_cow(),
                        )),
                        owner_id: None,
                    },
                    contract: &contract,
                    document_type,
                },
                &block_at(moved_to),
                &mut None,
                &mut None,
                Some(&transaction),
                platform_version,
            )
            .expect("the operations are built");
        let prepaid: Credits = operations
            .iter()
            .map(|operation| match operation {
                LowLevelDriveOperation::PreCalculatedFeeResult(fee) => fee.processing_fee,
                _ => 0,
            })
            .sum();
        changed
            .apply_batch_low_level_drive_operations(
                None,
                Some(&transaction),
                operations,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("the change is applied");

        // The trees of a document created as it is now, and nothing of what it was
        let created = setup_drive_with_initial_state_structure(Some(platform_version));
        apply_contract(&created, &contract, platform_version);
        let price = prepaid_removal(&created, &contract, &after, false, platform_version);
        create_document(&created, &contract, &after, true, None, platform_version);
        let path = grid_path(&contract);
        assert_eq!(
            count_trees_below(&changed, &path, Some(&transaction), platform_version),
            count_trees_below(&created, &path, None, platform_version),
        );
        let queued = queued_windows(&changed, Some(&transaction), platform_version);
        if moved_to == FILLED_AT {
            assert_eq!(queued.len(), 2);
        } else {
            // Every tree and queue entry the change makes is prepaid once, as for a creation
            assert_eq!(queued.len(), 4);
            assert_eq!(prepaid, price);
        }
    }
}

#[test]
fn should_prepay_the_removal_of_every_tree_and_queue_entry_a_write_creates() {
    let platform_version = PlatformVersion::latest();
    let schedule = &platform_version.fee_version.time_range_ttl;
    let per_tree = schedule.cleanup_processing_cost_per_tree;
    let per_level = schedule.cleanup_processing_cost_per_tree_path_level;
    let contract = windowed_contract(44, 1, 1, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, &contract, platform_version);

    // The level of the grid is 5 trees down: the documents root, the contract, its
    // documents, the type and the level. A window is created in it, the tree of the indexed
    // property in the window, the group's value tree in that and its reference tree in the
    // value tree. A queue entry is created 2 trees down, in `Misc` and the queue.
    let window = per_tree + 5 * per_level;
    let property = per_tree + 6 * per_level;
    let group = (per_tree + 7 * per_level) + (per_tree + 8 * per_level);
    let queue_entry = per_tree + 2 * per_level;

    let first = windowed_document(document_type, 1, FILLED_AT, "first");
    assert_eq!(
        prepaid_removal(&drive, &contract, &first, false, platform_version),
        OVERLAP * (window + property + group + queue_entry),
        "the first document of the windows creates everything"
    );
    create_document(&drive, &contract, &first, true, None, platform_version);

    let new_group = windowed_document(document_type, 2, FILLED_AT, "second");
    assert_eq!(
        prepaid_removal(&drive, &contract, &new_group, false, platform_version),
        OVERLAP * group,
        "a document of a new group in standing windows creates its group's trees"
    );

    let same_group = windowed_document(document_type, 3, FILLED_AT, "first");
    assert_eq!(
        prepaid_removal(&drive, &contract, &same_group, false, platform_version),
        0,
        "a document of a standing group creates no tree"
    );

    assert_eq!(
        prepaid_removal(&drive, &contract, &same_group, true, platform_version),
        OVERLAP * (window + property + group + queue_entry),
        "an estimate prepays for every tree the write could create"
    );
}

/// What a write prepays in each window it creates, by kind of tree, for an index of
/// `$createdAt` and one property under a grid at the top of a document type.
struct WindowPrices {
    window: Credits,
    property: Credits,
    group: Credits,
    queue_entry: Credits,
}

fn window_prices(platform_version: &PlatformVersion) -> WindowPrices {
    let schedule = &platform_version.fee_version.time_range_ttl;
    let removal = |levels: u64| {
        schedule.cleanup_processing_cost_per_tree
            + levels * schedule.cleanup_processing_cost_per_tree_path_level
    };
    WindowPrices {
        window: removal(5),
        property: removal(6),
        group: removal(7) + removal(8),
        queue_entry: removal(2),
    }
}

/// A delete of a window's only document prunes the window and leaves its queue entry, which
/// a write making the window again keeps and does not pay for again.
#[test]
fn should_not_charge_again_for_the_queue_entry_of_a_window_made_again() {
    let platform_version = PlatformVersion::latest();
    let prices = window_prices(platform_version);
    let contract = windowed_contract(57, 1, 1, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = drive_with_backlog(&contract, 1, platform_version);
    let path = grid_path(&contract);
    assert_eq!(
        queued_windows(&drive, None, platform_version).len() as u64,
        OVERLAP
    );

    let only = windowed_document(document_type, 1, FILLED_AT, "group000");
    drive
        .delete_document_for_contract(
            only.id(),
            &contract,
            "post",
            block_at(FILLED_AT),
            true,
            None,
            platform_version,
        )
        .expect("the document is deleted");
    assert_eq!(
        count_trees_below(&drive, &path, None, platform_version),
        0,
        "the delete pruned the windows"
    );
    assert_eq!(
        queued_windows(&drive, None, platform_version).len() as u64,
        OVERLAP,
        "and left their entries"
    );

    let again = windowed_document(document_type, 2, FILLED_AT, "group000");
    assert_eq!(
        prepaid_removal(&drive, &contract, &again, false, platform_version),
        OVERLAP * (prices.window + prices.property + prices.group),
        "the trees are paid for again, the entries are not"
    );
    create_document(&drive, &contract, &again, true, None, platform_version);
    assert_eq!(
        queued_windows(&drive, None, platform_version).len() as u64,
        OVERLAP
    );
}

/// A window made before protocol version 16 has no queue entry. A write that adds a tree
/// to it pays for the entry and queues it, so what it paid for is removed.
#[test]
fn should_queue_a_window_made_before_protocol_version_16_once_a_write_adds_to_it() {
    let before = PlatformVersion::get(15).expect("protocol version 15 exists");
    let platform_version = PlatformVersion::latest();
    let prices = window_prices(platform_version);
    let limit = platform_version
        .system_limits
        .max_time_range_ttl_drops_per_block
        .expect("the limit is set");
    let contract = windowed_contract(58, 1, 1, before);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = drive_with_backlog(&contract, 1, before);
    drive
        .insert_time_range_ttl_windows_tree(None, platform_version)
        .expect("the queue is created");
    let path = grid_path(&contract);

    // A new group in the 24 windows protocol version 15 made.
    let fresh = windowed_document(document_type, 2, FILLED_AT, "fresh");
    assert_eq!(
        prepaid_removal(&drive, &contract, &fresh, false, platform_version),
        OVERLAP * (prices.group + prices.queue_entry)
    );
    create_document(&drive, &contract, &fresh, true, None, platform_version);
    assert_eq!(
        queued_windows(&drive, None, platform_version).len() as u64,
        OVERLAP
    );
    // A document of a group the windows hold creates no tree and queues nothing more.
    let known = windowed_document(document_type, 3, FILLED_AT, "group000");
    assert_eq!(
        prepaid_removal(&drive, &contract, &known, false, platform_version),
        0
    );

    let drained = drive
        .drain_due_time_range_windows(&block_at(LATER), limit, None, platform_version)
        .expect("the run completes");
    assert_eq!(drained.removed_entries as u64, OVERLAP);
    assert_eq!(count_trees_below(&drive, &path, None, platform_version), 0);
}

#[test]
fn should_estimate_at_least_what_a_write_creating_every_tree_pays() {
    let platform_version = PlatformVersion::latest();
    // The deepest index a contract can declare: ten properties.
    let contract = windowed_contract(45, 1, 9, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, &contract, platform_version);

    let document = windowed_document(document_type, 1, FILLED_AT, "first");
    let estimated = create_document(&drive, &contract, &document, false, None, platform_version);
    let paid = create_document(&drive, &contract, &document, true, None, platform_version);
    assert!(
        estimated.processing_fee >= paid.processing_fee,
        "processing: the estimate of {} covers the {} paid",
        estimated.processing_fee,
        paid.processing_fee
    );
    assert!(
        estimated.storage_fee >= paid.storage_fee,
        "storage: the estimate of {} covers the {} paid",
        estimated.storage_fee,
        paid.storage_fee
    );
}

#[test]
fn should_prepay_at_least_what_the_fee_schedule_prices_the_drops_at() {
    let platform_version = PlatformVersion::latest();
    for properties_per_index in [1u64, 9] {
        let contract = windowed_contract(46, 1, properties_per_index, platform_version);
        let document_type = contract.document_type_for_name("post").expect("post");
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        apply_contract(&drive, &contract, platform_version);
        let mut prepaid: Credits = 0;
        for group in 0..40u64 {
            let document =
                windowed_document(document_type, 1, FILLED_AT, &format!("group{group:03}"));
            prepaid += prepaid_removal(&drive, &contract, &document, false, platform_version);
            create_document(&drive, &contract, &document, true, None, platform_version);
        }
        let transaction = drive.grove.start_transaction();
        let (drops_fee, drops) = schedule_cost_of_drops(
            &drive,
            &contract,
            LATER,
            u16::MAX,
            Some(&transaction),
            platform_version,
        );
        assert_eq!(drops, OVERLAP * (2 + 40 * 2 * properties_per_index));
        assert!(
            prepaid >= drops_fee.processing_fee,
            "an index of {} properties: the {prepaid} prepaid cover the {} the fee schedule \
             prices {drops} drops at",
            properties_per_index + 1,
            drops_fee.processing_fee
        );
    }
}

/// A `post` type with one index on `$createdAt`, `g0p0` and, when `deep`, `g0p1`, on a
/// grid of `overlap` windows with a `ttl`, carrying `aggregates` (the index's aggregate keywords),
/// and an `amount` to sum.
fn aggregating_contract(
    seed: u8,
    deep: bool,
    overlap: u64,
    aggregates: &[(&str, Value)],
    platform_version: &PlatformVersion,
) -> DataContract {
    let mut index_properties = vec![
        platform_value!({"$createdAt": "asc"}),
        platform_value!({"g0p0": "asc"}),
    ];
    if deep {
        index_properties.push(platform_value!({"g0p1": "asc"}));
    }
    let mut index = vec![
        (
            Value::Text("name".to_string()),
            Value::Text("trending".to_string()),
        ),
        (
            Value::Text("properties".to_string()),
            Value::Array(index_properties),
        ),
        (
            Value::Text("timeRange".to_string()),
            platform_value!({"on": "$createdAt", "range": overlap, "step": 1, "ttl": overlap}),
        ),
    ];
    index.extend(
        aggregates
            .iter()
            .map(|(keyword, value)| (Value::Text(keyword.to_string()), value.clone())),
    );
    DataContractFactory::new(platform_version.protocol_version)
        .expect("factory")
        .create_with_value_config(
            Identifier::from([seed; 32]),
            0,
            platform_value!({"post": {
                "type": "object",
                "properties": {
                    "g0p0": {"type": "string", "maxLength": 32, "position": 0},
                    "g0p1": {"type": "string", "maxLength": 32, "position": 1},
                    "amount": {"type": "integer", "minimum": 0, "maximum": 100_000_000, "position": 2},
                },
                "required": ["$createdAt", "g0p0", "g0p1", "amount"],
                "indices": [Value::Map(index)],
                "additionalProperties": false,
            }}),
            None,
            None,
        )
        .expect("the contract is valid")
        .data_contract_owned()
}

/// Keywords of an index with their values.
type IndexKeywords = Vec<(&'static str, Value)>;

/// The aggregate keywords of every kind of tree an index keeps its groups in.
fn aggregate_layouts() -> Vec<(&'static str, IndexKeywords)> {
    let on = Value::Bool(true);
    let counted = ("countable", Value::Text("countable".to_string()));
    let summed = ("summable", Value::Text("amount".to_string()));
    let averaged = ("averageable", Value::Text("amount".to_string()));
    let ranked_by_all = vec![
        counted.clone(),
        summed.clone(),
        ("rangeCountable", on.clone()),
        ("rangeSummable", on.clone()),
        ("rankedCountable", on.clone()),
        ("rankedSummable", on.clone()),
        ("rankedAverageable", on.clone()),
    ];
    vec![
        ("plain", vec![]),
        ("countable", vec![counted.clone()]),
        (
            "rangeCountable",
            vec![counted.clone(), ("rangeCountable", on.clone())],
        ),
        (
            "rankedCountable",
            vec![
                counted,
                ("rangeCountable", on.clone()),
                ("rankedCountable", on.clone()),
            ],
        ),
        ("summable", vec![summed.clone()]),
        (
            "rangeSummable",
            vec![summed.clone(), ("rangeSummable", on.clone())],
        ),
        (
            "rankedSummable",
            vec![
                summed,
                ("rangeSummable", on.clone()),
                ("rankedSummable", on.clone()),
            ],
        ),
        ("averageable", vec![averaged.clone()]),
        (
            "rangeAverageable",
            vec![averaged.clone(), ("rangeAverageable", on.clone())],
        ),
        (
            "rankedAverageable",
            vec![
                averaged,
                ("rangeAverageable", on.clone()),
                ("rankedAverageable", on),
            ],
        ),
        ("rankedByAll", ranked_by_all),
    ]
}

/// The aggregate keywords of an index of two properties that ranks the first of them, and of
/// one that ranks both.
fn earlier_ranking_layouts() -> Vec<(&'static str, IndexKeywords)> {
    [
        ("rankedAtFirst", platform_value!({"at": "g0p0"})),
        ("rankedAtBoth", platform_value!({"at": ["g0p0", "g0p1"]})),
    ]
    .into_iter()
    .map(|(name, at)| {
        (
            name,
            vec![
                ("countable", Value::Text("countable".to_string())),
                ("rangeCountable", Value::Bool(true)),
                ("rankedCountable", at),
            ],
        )
    })
    .collect()
}

/// Fills 24 windows of `contract` with `groups` groups, and returns what the writes prepaid
/// for removals, what the fee schedule prices the removals at, and how many there are.
fn prepaid_and_priced_removals(
    contract: &DataContract,
    groups: u64,
    platform_version: &PlatformVersion,
) -> (Credits, Credits, u64) {
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, contract, platform_version);
    let mut prepaid: Credits = 0;
    for group in 0..groups {
        let mut document =
            windowed_document(document_type, 1, FILLED_AT, &format!("group{group:05}"));
        if document_type.properties().contains_key("amount") {
            document.set("amount", Value::U64(5));
        }
        prepaid += prepaid_removal(&drive, contract, &document, false, platform_version);
        create_document(&drive, contract, &document, true, None, platform_version);
    }
    let path = grid_path(contract);
    let trees = count_trees_below(&drive, &path, None, platform_version);
    let transaction = drive.grove.start_transaction();
    let (priced, removals) = schedule_cost_of_drops(
        &drive,
        contract,
        LATER,
        u16::MAX,
        Some(&transaction),
        platform_version,
    );
    assert!(removals > 0, "the windows hold trees to remove");
    assert_eq!(removals, trees, "every tree is removed in one step");
    assert_eq!(
        count_trees_below(&drive, &path, Some(&transaction), platform_version),
        0
    );
    (prepaid, priced.processing_fee, removals)
}

/// What is prepaid is sized on what the fee schedule prices the removals at, for every kind
/// of tree an index keeps its groups in, a ranked one included, whose groups leave through a
/// delete that also rewrites the ordering.
#[test]
fn should_prepay_what_the_fee_schedule_prices_the_removals_at_for_every_kind_of_index() {
    let platform_version = PlatformVersion::latest();
    let layouts = aggregate_layouts()
        .into_iter()
        .flat_map(|(name, aggregates)| {
            [(name, false, aggregates.clone()), (name, true, aggregates)]
        })
        .chain(
            earlier_ranking_layouts()
                .into_iter()
                .map(|(name, aggregates)| (name, true, aggregates)),
        );
    for (name, deep, aggregates) in layouts {
        let contract = aggregating_contract(54, deep, OVERLAP, &aggregates, platform_version);
        let (prepaid, priced, removals) =
            prepaid_and_priced_removals(&contract, 40, platform_version);
        assert!(
            prepaid >= priced,
            "{name}, deep {deep}: the {prepaid} prepaid cover the {priced} the fee \
                 schedule prices {removals} removals at"
        );
    }
}

/// What one more group in a window of `groups` groups prepays for its removal, and what the
/// fee schedule prices the removal of a group of that window at.
///
/// The groups have values of 32 bytes, the size of an identifier, and come in no order, with
/// amounts that differ: a window filled in the order of its values is cheaper to empty.
///
/// With `deep` the index has a second property, with one value in each group.
fn prepaid_and_priced_removal_of_a_group(
    aggregates: &[(&str, Value)],
    deep: bool,
    groups: u64,
    platform_version: &PlatformVersion,
) -> (Credits, Credits) {
    const GROUPS_PER_BATCH: u64 = 50;
    const GROUPS_REMOVED: u64 = 200;

    // The removals a group takes: its reference tree and its value tree, or with a second
    // property those of its one value there, then the tree of that property and the value
    // tree of the group.
    let removals_per_group: u64 = if deep { 4 } else { 2 };
    let contract = aggregating_contract(55, deep, 1, aggregates, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, &contract, platform_version);
    let document_of = |group: u64| {
        // An odd factor keeps the groups apart and scatters them over the tree. The number
        // comes first, as the id of the document is made of the start of the value.
        let scattered = (group as u32).wrapping_mul(0x9E37_79B1);
        let value = format!("{scattered:010}{}", "x".repeat(22));
        let mut document = windowed_document(document_type, 1, FILLED_AT, &value);
        document.set("amount", Value::U64(group % 1_000));
        document
    };
    // The first document creates the window, which those of one batch cannot share.
    create_document(
        &drive,
        &contract,
        &document_of(0),
        true,
        None,
        platform_version,
    );
    let mut filled = 1;
    while filled < groups {
        let end = (filled + GROUPS_PER_BATCH).min(groups);
        let operations = (filled..end)
            .map(|group| {
                DriveOperation::DocumentOperation(DocumentOperationType::AddDocument {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentOwnedInfo((
                            document_of(group),
                            StorageFlags::optional_default_as_cow(),
                        )),
                        owner_id: None,
                    },
                    contract_info: DataContractInfo::BorrowedDataContract(&contract),
                    document_type_info: DocumentTypeInfo::DocumentTypeRef(document_type),
                    override_document: false,
                })
            })
            .collect();
        drive
            .apply_drive_operations(
                operations,
                true,
                &BlockInfo {
                    time_ms: FILLED_AT,
                    ..Default::default()
                },
                None,
                platform_version,
            )
            .expect("the documents are created");
        filled = end;
    }

    let prepaid = prepaid_removal(
        &drive,
        &contract,
        &document_of(groups),
        false,
        platform_version,
    );
    let budget = (groups.min(GROUPS_REMOVED) * removals_per_group) as u16;
    let transaction = drive.grove.start_transaction();
    let (priced, removals) = schedule_cost_of_drops(
        &drive,
        &contract,
        LATER,
        budget,
        Some(&transaction),
        platform_version,
    );
    assert_eq!(
        removals,
        u64::from(budget),
        "every removal is one of a group"
    );
    (
        prepaid,
        priced.processing_fee * removals_per_group / removals,
    )
}

/// The layouts whose removals are checked against the price in a large window, and whether
/// the index has a second property.
fn layouts_of_large_windows() -> Vec<(&'static str, bool, IndexKeywords)> {
    aggregate_layouts()
        .into_iter()
        .map(|(name, aggregates)| (name, false, aggregates))
        .chain(
            earlier_ranking_layouts()
                .into_iter()
                .map(|(name, aggregates)| (name, true, aggregates)),
        )
        .collect()
}

/// A removal costs more the more groups its window holds, which nobody knows when a group is
/// created, so the price is sized for a large window: at 2,000 groups it covers every kind
/// of index with room to spare.
///
/// Five kinds are held to [`CALIBRATION`] as well: what the fee schedule prices their removals
/// at here to what it was when the prices were set, and what a group prepays to the price of a
/// removal in a window of a million groups. When it fails, the price of a large window may
/// have moved too: run the ignored tests below, set `FEE_TIME_RANGE_TTL_VERSION1` from them,
/// then the numbers of [`CALIBRATION`].
#[test]
fn should_prepay_what_the_removals_of_a_window_of_2000_groups_are_priced_at() {
    let platform_version = PlatformVersion::latest();
    let mut calibrated_layouts = 0;
    for (name, deep, aggregates) in layouts_of_large_windows() {
        let (prepaid, priced) =
            prepaid_and_priced_removal_of_a_group(&aggregates, deep, 2_000, platform_version);
        assert!(
            prepaid * 3 >= priced * 4,
            "{name}: the {prepaid} a group prepays are a third above the {priced} the fee \
             schedule prices its removal at"
        );
        let Some((_, at_2000_groups, at_a_million_groups)) =
            CALIBRATION.iter().find(|(layout, _, _)| *layout == name)
        else {
            continue;
        };
        calibrated_layouts += 1;
        assert!(
            priced.abs_diff(*at_2000_groups) * 50 <= *at_2000_groups,
            "{name}: the removal of a group is priced at {priced}, more than 2% from the \
             {at_2000_groups} it was when the prices were set"
        );
        assert_covers_within_half(name, prepaid, *at_a_million_groups);
    }
    assert_eq!(
        calibrated_layouts,
        CALIBRATION.len(),
        "every calibrated layout is checked"
    );
}

/// What the removal of a group was priced at when `FEE_TIME_RANGE_TTL_VERSION1` was set, by
/// layout: in a window of 2,000 groups and in one of a million.
const CALIBRATION: [(&str, Credits, Credits); 5] = [
    ("plain", 2_085_346, 3_220_887),
    ("rangeAverageable", 2_572_998, 4_159_730),
    ("rankedAverageable", 5_973_897, 10_278_865),
    ("rankedByAll", 11_616_396, 20_667_286),
    ("rankedAtFirst", 9_276_096, 16_226_554),
];

/// What a group prepays covers what its removal is priced at, and stays within half above it.
fn assert_covers_within_half(layout: &str, prepaid: Credits, priced: Credits) {
    assert!(
        prepaid >= priced && prepaid * 2 < priced * 3,
        "{layout}: a group prepays {prepaid}, the fee schedule prices its removal at {priced}"
    );
}

/// The size `FEE_TIME_RANGE_TTL_VERSION1` is set at: what a group prepays covers the price of
/// its removal from a window of a million groups, and stays within half above it.
fn assert_prepays_the_removals_of_a_window_of_a_million_groups(layout: &str) {
    let (_, deep, aggregates) = layouts_of_large_windows()
        .into_iter()
        .find(|(name, _, _)| *name == layout)
        .expect("the layout exists");
    let (prepaid, priced) = prepaid_and_priced_removal_of_a_group(
        &aggregates,
        deep,
        1_000_000,
        PlatformVersion::latest(),
    );
    println!("{layout}: a group prepays {prepaid}, its removal is priced at {priced}");
    assert_covers_within_half(layout, prepaid, priced);
}

// Run these when the fee schedule or what a removal does changes.

#[test]
#[ignore = "fills a window of a million groups, which takes ten minutes or more"]
fn should_prepay_the_removals_of_a_window_of_a_million_groups_of_a_plain_index() {
    assert_prepays_the_removals_of_a_window_of_a_million_groups("plain");
}

#[test]
#[ignore = "fills a window of a million groups, which takes ten minutes or more"]
fn should_prepay_the_removals_of_a_window_of_a_million_groups_of_a_range_index() {
    assert_prepays_the_removals_of_a_window_of_a_million_groups("rangeAverageable");
}

#[test]
#[ignore = "fills a window of a million groups, which takes ten minutes or more"]
fn should_prepay_the_removals_of_a_window_of_a_million_groups_of_a_ranked_index() {
    assert_prepays_the_removals_of_a_window_of_a_million_groups("rankedAverageable");
}

#[test]
#[ignore = "fills a window of a million groups, which takes ten minutes or more"]
fn should_prepay_the_removals_of_a_window_of_a_million_groups_ranked_by_every_aggregate() {
    assert_prepays_the_removals_of_a_window_of_a_million_groups("rankedByAll");
}

#[test]
#[ignore = "fills a window of a million groups, which takes ten minutes or more"]
fn should_prepay_the_removals_of_a_window_of_a_million_groups_ranked_by_an_earlier_property() {
    assert_prepays_the_removals_of_a_window_of_a_million_groups("rankedAtFirst");
}

/// What the cost estimate a client is given names as prepaid for the removal of the trees and
/// queue entries that creating `document` creates.
fn estimated_removal(
    contract: &DataContract,
    document: &Document,
    platform_version: &PlatformVersion,
) -> Credits {
    document_create_cost(
        contract,
        contract.document_type_for_name("post").expect("post"),
        document,
        &CostAssumptions::new(platform_version),
        platform_version,
    )
    .expect("the cost is estimated")
    .processing
    .into_iter()
    .find(|part| part.code == "timeWindowCleanup")
    .expect("the estimate names the prepaid removal")
    .credits
    .new_values
}

/// The estimate a client is given names the same prepaid removal as the write is charged,
/// under a ranked index too.
#[test]
fn should_estimate_the_prepaid_removal_a_write_under_a_ranked_index_is_charged() {
    let platform_version = PlatformVersion::latest();
    let schedule = &platform_version.fee_version.time_range_ttl;
    for (name, aggregates) in aggregate_layouts()
        .into_iter()
        .chain(earlier_ranking_layouts())
    {
        let contract = aggregating_contract(56, true, OVERLAP, &aggregates, platform_version);
        let document_type = contract.document_type_for_name("post").expect("post");
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        apply_contract(&drive, &contract, platform_version);
        let mut document = windowed_document(document_type, 1, FILLED_AT, "first");
        document.set("amount", Value::U64(5));
        let prepaid = prepaid_removal(&drive, &contract, &document, false, platform_version);
        let estimated = estimated_removal(&contract, &document, platform_version);
        assert_eq!(estimated, prepaid, "{name}");
        // In each window: the window, the tree of the first property, the value tree of
        // its group, the tree of the second property in it, the value tree of its group
        // there and that tree's reference tree, then the window's queue entry.
        let per_tree = schedule.cleanup_processing_cost_per_tree;
        let per_level = schedule.cleanup_processing_cost_per_tree_path_level;
        let unranked = OVERLAP * (7 * per_tree + (5 + 6 + 7 + 8 + 9 + 10 + 2) * per_level);
        // The trees at or under a group of the first property are four in each window, of
        // the second two. A ranked index ranks its last property unless it names others.
        let rewrites = match name {
            "rankedByAll" => 3 * 2,
            "rankedAtFirst" => 4,
            "rankedAtBoth" => 4 + 2,
            name if name.starts_with("ranked") => 2,
            _ => 0,
        };
        let ranked = OVERLAP * rewrites * schedule.cleanup_processing_cost_per_ranking;
        assert_eq!(prepaid, unranked + ranked, "{name}");
    }
}

#[test]
fn should_remove_the_expired_windows_of_an_index_no_write_reaches_again_within_the_limit() {
    let platform_version = PlatformVersion::latest();
    let limit = platform_version
        .system_limits
        .max_time_range_ttl_drops_per_block
        .expect("the limit is set");
    let contract = windowed_contract(47, 1, 1, platform_version);
    let drive = drive_with_backlog(&contract, 40, platform_version);
    let path = grid_path(&contract);
    let trees = count_trees_below(&drive, &path, None, platform_version);
    assert_eq!(trees, 1_968);

    // Nothing has expired while the block time is at the first window's expiry.
    let first_expiry = FILLED_AT - (OVERLAP - 1) * SECOND + OVERLAP * SECOND;
    assert_eq!(
        drive
            .drain_due_time_range_windows(&block_at(first_expiry), limit, None, platform_version)
            .expect("the run completes"),
        DrainedTimeRangeWindows::default()
    );
    assert_eq!(
        count_trees_below(&drive, &path, None, platform_version),
        trees
    );

    // One block spends the limit and no more, all of it on drops under the oldest entry's
    // grid, which it does not finish.
    let first_block = drive
        .drain_due_time_range_windows(&block_at(LATER), limit, None, platform_version)
        .expect("the run completes");
    assert_eq!(
        first_block,
        DrainedTimeRangeWindows {
            dropped_trees: u32::from(limit),
            removed_entries: 0,
            orphaned_entries: 0,
        }
    );
    assert_eq!(
        count_trees_below(&drive, &path, None, platform_version),
        trees - u64::from(first_block.dropped_trees)
    );
    assert_eq!(
        queued_windows(&drive, None, platform_version).len() as u64,
        OVERLAP
    );

    // Later blocks finish, with no write in between.
    let mut dropped = u64::from(first_block.dropped_trees);
    let mut removed = 0;
    let mut blocks = 1;
    while !queued_windows(&drive, None, platform_version).is_empty() {
        let block = drive
            .drain_due_time_range_windows(
                &block_at(LATER + blocks * SECOND),
                limit,
                None,
                platform_version,
            )
            .expect("the run completes");
        assert!(block.dropped_trees + block.removed_entries <= u32::from(limit));
        dropped += u64::from(block.dropped_trees);
        removed += u64::from(block.removed_entries);
        blocks += 1;
        assert!(blocks < 10, "the backlog is gone within a few blocks");
    }
    assert_eq!(dropped, trees);
    assert_eq!(removed, OVERLAP);
    assert_eq!(count_trees_below(&drive, &path, None, platform_version), 0);
}

#[test]
fn should_make_progress_on_the_oldest_grid_with_the_smallest_limit() {
    let platform_version = PlatformVersion::latest();
    let contract = windowed_contract(52, 1, 1, platform_version);
    let drive = drive_with_backlog(&contract, 1, platform_version);
    let path = grid_path(&contract);
    // 24 windows of 3 trees below each.
    assert_eq!(
        count_trees_below(&drive, &path, None, platform_version),
        OVERLAP * 4
    );
    let mut blocks = 0;
    while !queued_windows(&drive, None, platform_version).is_empty() {
        let drained = drive
            .drain_due_time_range_windows(&block_at(LATER), 1, None, platform_version)
            .expect("the run completes");
        assert_eq!(
            drained.dropped_trees + drained.removed_entries,
            1,
            "a block of limit 1 drops one tree or removes one entry"
        );
        blocks += 1;
    }
    // Every tree and every entry, one a block.
    assert_eq!(blocks, OVERLAP * 4 + OVERLAP);
    assert_eq!(count_trees_below(&drive, &path, None, platform_version), 0);
}

#[test]
fn should_leave_a_window_that_has_not_expired() {
    let platform_version = PlatformVersion::latest();
    let limit = platform_version
        .system_limits
        .max_time_range_ttl_drops_per_block
        .expect("the limit is set");
    let contract = windowed_contract(48, 1, 1, platform_version);
    let drive = drive_with_backlog(&contract, 2, platform_version);
    let path = grid_path(&contract);

    // Ten seconds after the oldest window expired: ten windows are gone, fourteen stand.
    let oldest_expiry = FILLED_AT - (OVERLAP - 1) * SECOND + OVERLAP * SECOND;
    let drained = drive
        .drain_due_time_range_windows(
            &block_at(oldest_expiry + 10 * SECOND),
            limit,
            None,
            platform_version,
        )
        .expect("the run completes");
    // A window holds the tree of the indexed property and two trees for each group.
    assert_eq!(
        drained,
        DrainedTimeRangeWindows {
            dropped_trees: 10 * 6,
            removed_entries: 10,
            orphaned_entries: 0,
        }
    );
    assert_eq!(
        count_trees_below(&drive, &path, None, platform_version),
        14 * 6
    );
    assert_eq!(queued_windows(&drive, None, platform_version).len(), 14);
}

#[test]
fn should_delete_a_document_whose_expired_windows_stand_and_one_whose_windows_are_gone() {
    let platform_version = PlatformVersion::latest();
    let limit = platform_version
        .system_limits
        .max_time_range_ttl_drops_per_block
        .expect("the limit is set");
    let contract = windowed_contract(50, 1, 1, platform_version);
    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = drive_with_backlog(&contract, 2, platform_version);
    let path = grid_path(&contract);
    assert_eq!(
        count_trees_below(&drive, &path, None, platform_version),
        OVERLAP * 6
    );
    let delete = |group: &str| {
        let document = windowed_document(document_type, 1, FILLED_AT, group);
        drive
            .delete_document_for_contract(
                document.id(),
                &contract,
                "post",
                block_at(LATER),
                true,
                None,
                platform_version,
            )
            .expect("the document is deleted");
    };

    // No block has ended since the windows expired: they stand, and the delete removes
    // the document's entries from them, its group's trees going with their last entry.
    delete("group000");
    assert_eq!(
        count_trees_below(&drive, &path, None, platform_version),
        OVERLAP * 4
    );

    // The block end drops what is left of them.
    drive
        .drain_due_time_range_windows(&block_at(LATER), limit, None, platform_version)
        .expect("the run completes");
    assert_eq!(count_trees_below(&drive, &path, None, platform_version), 0);

    // The other document's entries went with the windows; its delete removes the rest.
    delete("group001");
}

#[test]
fn should_remove_windows_created_before_protocol_version_16_with_the_next_that_expires() {
    let before = PlatformVersion::get(15).expect("protocol version 15 exists");
    let platform_version = PlatformVersion::latest();
    let limit = platform_version
        .system_limits
        .max_time_range_ttl_drops_per_block
        .expect("the limit is set");
    let contract = windowed_contract(49, 1, 1, before);
    let document_type = contract.document_type_for_name("post").expect("post");
    // Protocol version 15 keeps no queue and its writes need none.
    let drive = drive_with_backlog(&contract, 2, before);
    let path = grid_path(&contract);
    assert_eq!(count_trees_below(&drive, &path, None, before), OVERLAP * 6);

    // The first block of protocol version 16 creates the queue, empty.
    drive
        .insert_time_range_ttl_windows_tree(None, platform_version)
        .expect("the queue is created");
    assert!(queued_windows(&drive, None, platform_version).is_empty());

    // With no entry, the old windows stay however late it gets.
    assert_eq!(
        drive
            .drain_due_time_range_windows(&block_at(LATER), limit, None, platform_version)
            .expect("the run completes"),
        DrainedTimeRangeWindows::default()
    );

    // A write under protocol version 16, one second after the old ones, creates one window.
    let document = windowed_document(document_type, 2, FILLED_AT + SECOND, "group000");
    create_document(&drive, &contract, &document, true, None, platform_version);
    assert_eq!(queued_windows(&drive, None, platform_version).len(), 1);

    // Once that window expires, every expired window of its grid goes with it.
    let drained = drive
        .drain_due_time_range_windows(&block_at(LATER), limit, None, platform_version)
        .expect("the run completes");
    assert_eq!(drained.removed_entries, 1);
    assert_eq!(count_trees_below(&drive, &path, None, platform_version), 0);
    assert!(queued_windows(&drive, None, platform_version).is_empty());
}

#[test]
fn should_remove_a_queue_entry_that_names_no_grid() {
    let platform_version = PlatformVersion::latest();
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let entries = [
        // A contract that does not exist.
        TimeRangeTtlWindowEntry {
            expires_at_ms: FILLED_AT,
            contract_id: [9; 32],
            document_type_name: "post".to_string(),
            grid_level_key: b"$createdAt#24#1".to_vec(),
        }
        .to_key(),
        // A key too short to name a grid.
        FILLED_AT.to_be_bytes().to_vec(),
    ];
    for key in &entries {
        drive
            .grove_insert(
                (&time_range_ttl_windows_path()).into(),
                key,
                Element::Item(vec![], None),
                None,
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("the entry is written");
    }
    let drained = drive
        .drain_due_time_range_windows(&block_at(LATER), 16, None, platform_version)
        .expect("the run completes");
    assert_eq!(
        drained,
        DrainedTimeRangeWindows {
            dropped_trees: 0,
            removed_entries: 0,
            orphaned_entries: 2,
        }
    );
    assert!(queued_windows(&drive, None, platform_version).is_empty());
}

#[test]
fn should_not_remove_expired_windows_after_a_block_before_protocol_version_16() {
    let before = PlatformVersion::get(15).expect("protocol version 15 exists");
    let drive = setup_drive_with_initial_state_structure(Some(before));
    assert!(matches!(
        drive.drain_due_time_range_windows(&block_at(LATER), 16, None, before),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));
    assert!(matches!(
        drive.insert_time_range_ttl_windows_tree(None, before),
        Err(Error::Drive(DriveError::VersionNotActive { .. }))
    ));
}

/// Two indexes share a window and its first property, which one of them ranks. The trees of
/// the other under a group of that property prepay the ranking too: their removal rewrites the
/// group's row like the removal of the ranked index's own.
#[test]
fn should_prepay_the_rankings_of_a_property_for_the_trees_of_another_index_under_it() {
    let platform_version = PlatformVersion::latest();
    let schedule = &platform_version.fee_version.time_range_ttl;
    let contract = DataContractFactory::new(platform_version.protocol_version)
        .expect("factory")
        .create_with_value_config(
            Identifier::from([59; 32]),
            0,
            platform_value!({"post": {
                "type": "object",
                "properties": {
                    "g0p0": {"type": "string", "maxLength": 32, "position": 0},
                    "g0p1": {"type": "string", "maxLength": 32, "position": 1},
                },
                "required": ["$createdAt", "g0p0", "g0p1"],
                "indices": [
                    {
                        "name": "ranked",
                        "properties": [{"$createdAt": "asc"}, {"g0p0": "asc"}],
                        "timeRange": {"on": "$createdAt", "range": 1, "step": 1, "ttl": 1},
                        "countable": "countable",
                        "rangeCountable": true,
                        "rankedCountable": true,
                    },
                    {
                        "name": "plain",
                        "properties": [{"$createdAt": "asc"}, {"g0p0": "asc"}, {"g0p1": "asc"}],
                        "timeRange": {"on": "$createdAt", "range": 1, "step": 1, "ttl": 1},
                    },
                ],
                "additionalProperties": false,
            }}),
            None,
            None,
        )
        .expect("the contract is valid")
        .data_contract_owned();
    let (prepaid, priced, _) = prepaid_and_priced_removals(&contract, 40, platform_version);
    assert!(
        prepaid >= priced,
        "the {prepaid} prepaid cover the {priced} the fee schedule prices the removals at"
    );

    let document_type = contract.document_type_for_name("post").expect("post");
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    apply_contract(&drive, &contract, platform_version);
    let first = windowed_document(document_type, 1, FILLED_AT, "first");
    assert_eq!(
        estimated_removal(&contract, &first, platform_version),
        prepaid_removal(&drive, &contract, &first, false, platform_version),
        "the estimate names what the first document of a window is charged"
    );
    create_document(&drive, &contract, &first, true, None, platform_version);
    // A new group: its value tree and reference tree, and for the plain index the tree of the
    // second property, the value tree of its group there and that tree's reference tree.
    let second = windowed_document(document_type, 1, FILLED_AT, "second");
    let trees = 5 * schedule.cleanup_processing_cost_per_tree
        + (7 + 8 + 8 + 9 + 10) * schedule.cleanup_processing_cost_per_tree_path_level;
    assert_eq!(
        prepaid_removal(&drive, &contract, &second, false, platform_version),
        trees + 5 * schedule.cleanup_processing_cost_per_ranking
    );
}
