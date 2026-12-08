//! What the first block of protocol version 16 costs a node on the contracts a network
//! holds: the time its protocol change events take, the time the block's transaction takes
//! to commit and the most memory the process holds meanwhile.
//!
//! The events rewrite the contracts in state to their typed definitions
//! (`Drive::rewrite_contracts_as_definitions`), one stored contract read and at most one
//! written for each contract, up to the bytes the block may read
//! (`max_contract_bytes_read_by_definitions_rewrite`). The measurement stores every contract create and update of a
//! network's history, as `scripts/fetch_platform_history.py` fetches it, and runs the events
//! on that state.
//!
//! It is an approximation of what a node stores, not a copy of it:
//!
//! * a contract of a block before protocol version 14 is stored as protocol version 14
//!   stores it, where a node holds it as its own version did (format version 0 before
//!   protocol version 9);
//! * the contracts are built from the bytes their transitions carried, without what a block
//!   stamps on them, and a contract a token configuration update stored again is not
//!   stored again here;
//! * the documents beneath the contracts are absent, which the rewrite does not read.
//!
//! The memory reported is the most bytes the process held through Rust's allocator above
//! what it held before the block. RocksDB allocates outside it, the writes of the block's
//! transaction among them, so it is not the memory of the process.
//!
//! It is ignored: it measures, and asserts nothing about time. Run it in a release build:
//!
//! ```text
//! PLATFORM_HISTORY_CORPUS=/path/to/corpus cargo test --release -p drive-abci \
//!     --test protocol_16_activation_cost -- --ignored --nocapture
//! ```

use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::schema::allowed_top_level_properties::strip_unknown_properties_from_document_schema;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::platform_value::string_encoding::{decode, Encoding};
use dpp::platform_value::Identifier;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::util::storage_flags::StorageFlags;
use drive_abci::platform_types::platform::Platform;
use drive_abci::platform_types::platform_state::PlatformState;
use drive_abci::rpc::core::MockCoreRPCLike;
use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use serde::Deserialize;
use std::alloc::{GlobalAlloc, Layout, System};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Counts the bytes the process holds, and the most it held since the last reset.
struct CountingAllocator;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call is passed to the system allocator unchanged; the counters are beside it.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            let held = HELD.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(held, Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(pointer, layout)
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_pointer = System.realloc(pointer, layout, new_size);
        if !new_pointer.is_null() {
            if new_size >= layout.size() {
                let grown = new_size - layout.size();
                let held = HELD.fetch_add(grown, Ordering::Relaxed) + grown;
                PEAK.fetch_max(held, Ordering::Relaxed);
            } else {
                HELD.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new_pointer
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// What the first block of protocol version 16 took.
#[derive(Debug)]
struct ActivationCost {
    /// The contracts in state before the block.
    contracts: usize,
    /// The stored contracts before the block: one for a contract without history, one for
    /// each revision of a contract keeping it.
    stored_contracts: usize,
    /// The bytes they took before the block, and after it.
    stored_bytes_before: usize,
    stored_bytes_after: usize,
    /// How many of them the block left with their schemas, and the first of them with why.
    left_with_schemas: usize,
    first_left_with_schemas: Vec<String>,
    /// The revisions before the latest of the contracts keeping their history, which the
    /// block does not read.
    earlier_revisions: usize,
    /// The contracts a second walk, free to read every contract, rewrites: more than none
    /// where the block stopped at the bytes it may read. A contract past those bytes that
    /// such a walk also keeps with its schemas is counted with the ones left with their
    /// schemas, not here.
    left_past_the_budget: usize,
    /// The time of `perform_events_on_first_block_of_protocol_change`.
    events: Duration,
    /// The time the block's transaction took to commit.
    commit: Duration,
    /// The most bytes the process held through Rust's allocator above what it held before
    /// the block. RocksDB's own allocations are not in it.
    peak_bytes_above_start: usize,
}

/// A platform at protocol version 15 with its genesis state and no masternode.
fn platform_at_15() -> TempPlatform<MockCoreRPCLike> {
    TestPlatformBuilder::new()
        .with_initial_protocol_version(15)
        .build_with_mock_rpc()
        .with_no_core_masternodes()
        .set_genesis_state()
}

/// A stored contract: the id of its contract and its bytes.
type StoredContract = ([u8; 32], Vec<u8>);

/// Each stored contract of the state: its bytes, one for a contract without history and one
/// for each revision of a contract keeping it.
fn stored_contracts(
    drive: &Drive,
    platform_version: &PlatformVersion,
) -> (usize, Vec<StoredContract>) {
    use drive::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
    use drive::grovedb::{Element, PathQuery, Query, SizedQuery};
    use drive::query::QueryResultType;
    use drive::util::grove_operations::DirectQueryType;

    let ids = drive
        .fetch_contract_ids(None, u16::MAX, None, platform_version)
        .expect("expected the contract ids");
    assert!(
        ids.len() < u16::MAX as usize,
        "more contracts than one read"
    );
    let mut stored = Vec::new();
    for id in &ids {
        let element = drive
            .grove_get_raw(
                (&contract_root_path(id.as_slice())).into(),
                &[0],
                DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to read the contract element")
            .expect("expected the contract element");
        match element {
            Element::Item(bytes, _) => stored.push((*id, bytes)),
            Element::Tree(..) => {
                let mut query = Query::new();
                query.insert_all();
                let path_query = PathQuery::new(
                    contract_keeping_history_root_path(id.as_slice())
                        .iter()
                        .map(|part| part.to_vec())
                        .collect(),
                    SizedQuery::new(query, None, None),
                );
                let (revisions, _) = drive
                    .grove_get_raw_path_query(
                        &path_query,
                        None,
                        QueryResultType::QueryKeyElementPairResultType,
                        &mut vec![],
                        &platform_version.drive,
                    )
                    .expect("expected to read the history");
                for (_, element) in revisions.to_key_elements() {
                    if let Element::Item(bytes, _) = element {
                        stored.push((*id, bytes));
                    }
                }
            }
            element => panic!("unexpected contract element: {element:?}"),
        }
    }
    (ids.len(), stored)
}

/// Runs the protocol change events of the first block of protocol version 16 on `platform`,
/// in a transaction, and commits it.
fn activate_16(platform: &Platform<MockCoreRPCLike>) -> ActivationCost {
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
    let (contracts, before) = stored_contracts(&platform.drive, version_15);
    let state = platform.state.load();
    let mut block_state = PlatformState::clone(&state);
    let block_info = BlockInfo {
        time_ms: 1_800_000_000_000,
        height: 1_000_000,
        core_height: 1,
        epoch: Epoch::new(100).expect("expected an epoch"),
    };
    // The cache as a node that has been running holds it does not matter here: the events
    // empty it first
    let held_before = HELD.load(Ordering::Relaxed);
    PEAK.store(held_before, Ordering::Relaxed);

    let transaction = platform.drive.grove.start_transaction();
    let started = Instant::now();
    platform
        .perform_events_on_first_block_of_protocol_change(
            &state,
            &mut block_state,
            &block_info,
            &transaction,
            15,
            version_16,
        )
        .expect("expected the protocol change from 15 to 16 to succeed");
    let events = started.elapsed();
    let started = Instant::now();
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit");
    let commit = started.elapsed();
    let peak_bytes_above_start = PEAK.load(Ordering::Relaxed).saturating_sub(held_before);

    let (_, after) = stored_contracts(&platform.drive, version_16);
    // A second walk, outside what is measured and free to read every contract, finds each
    // one the block rewrote as its definitions, rewrites the ones the block left past the
    // bytes it may read that read as definitions, and reports the ones a walk leaves with
    // their schemas, on either side of those bytes
    let mut reading_every_contract = version_16.clone();
    reading_every_contract
        .system_limits
        .max_contract_bytes_read_by_definitions_rewrite = Some(u64::MAX);
    let transaction = platform.drive.grove.start_transaction();
    let kept = platform
        .drive
        .rewrite_contracts_as_definitions(&transaction, &reading_every_contract)
        .expect("expected the second walk to pass over every stored contract");
    drop(transaction);
    assert!(!kept.stopped_at_the_budget);
    let left_past_the_budget = kept.rewritten;
    // What is stored with its schemas after the block: the contracts the walk kept, and the
    // revisions before the latest of a contract keeping its history, which it does not read
    let stored_with_schemas = after
        .iter()
        .filter(|(_, bytes)| bytes.first() != Some(&3))
        .count();
    assert!(stored_with_schemas >= kept.kept);
    ActivationCost {
        contracts,
        stored_contracts: before.len(),
        stored_bytes_before: before.iter().map(|(_, bytes)| bytes.len()).sum(),
        // The token market contract the block adds is not one it rewrote
        stored_bytes_after: after.iter().map(|(_, bytes)| bytes.len()).sum(),
        left_with_schemas: kept.kept,
        earlier_revisions: stored_with_schemas
            .saturating_sub(kept.kept)
            .saturating_sub(left_past_the_budget),
        left_past_the_budget,
        first_left_with_schemas: kept
            .first_kept
            .iter()
            .map(|kept| format!("{}: {}", Identifier::from(kept.contract_id), kept.reason))
            .collect(),
        events,
        commit,
        peak_bytes_above_start,
    }
}

fn report(what: &str, cost: &ActivationCost) {
    println!(
        "{what}: {} contracts, {} stored contracts ({} bytes before, {} after, {} left with \
         their schemas, {} earlier revisions not read, {} more rewritten by a walk free to read \
         every contract); events {:.1} ms, commit {:.1} ms, total {:.1} ms; peak Rust \
         allocations above start {:.1} MiB",
        cost.contracts,
        cost.stored_contracts,
        cost.stored_bytes_before,
        cost.stored_bytes_after,
        cost.left_with_schemas,
        cost.earlier_revisions,
        cost.left_past_the_budget,
        cost.events.as_secs_f64() * 1_000.0,
        cost.commit.as_secs_f64() * 1_000.0,
        (cost.events + cost.commit).as_secs_f64() * 1_000.0,
        cost.peak_bytes_above_start as f64 / (1024.0 * 1024.0),
    );
    for left in &cost.first_left_with_schemas {
        println!("  left with its schemas: {left}");
    }
}

/// A transition of a network's history, as `scripts/fetch_platform_history.py` writes it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transaction {
    /// A number or its decimal string: the explorer serves both
    block_height: serde_json::Value,
    #[serde(rename = "type")]
    kind: String,
    data: Option<String>,
    status: String,
    timestamp: Option<String>,
}

impl Transaction {
    fn height(&self) -> u64 {
        match &self.block_height {
            serde_json::Value::Number(number) => number.as_u64(),
            serde_json::Value::String(text) => text.parse().ok(),
            _ => None,
        }
        .expect("expected a block height")
    }

    fn block_time_ms(&self) -> Option<u64> {
        self.timestamp
            .as_deref()
            .and_then(|timestamp| chrono::DateTime::parse_from_rfc3339(timestamp).ok())
            .and_then(|time| u64::try_from(time.timestamp_millis()).ok())
    }
}

#[derive(Deserialize)]
struct ProtocolVersions {
    first_height: BTreeMap<String, u64>,
}

/// Stores every contract create and update of the network's history under `directory`, each
/// at the protocol version of its block, and returns how many were stored and how many
/// could not be.
fn store_history(platform: &Platform<MockCoreRPCLike>, directory: &Path) -> (usize, usize) {
    let versions: ProtocolVersions = serde_json::from_str(
        &std::fs::read_to_string(directory.join("protocol_versions.json"))
            .expect("expected protocol_versions.json"),
    )
    .expect("expected protocol versions");
    let mut first_heights: Vec<(u64, u32)> = versions
        .first_height
        .iter()
        .map(|(version, height)| (*height, version.parse().expect("expected a version")))
        .collect();
    first_heights.sort();
    let protocol_version_at = |height: u64| {
        first_heights
            .iter()
            .take_while(|(first, _)| *first <= height)
            .last()
            .map(|(_, version)| *version)
            .unwrap_or(1)
    };

    let (mut stored, mut skipped) = (0, 0);
    let mut last_time_ms = 0;
    let history = std::fs::read_to_string(directory.join("transactions.jsonl"))
        .expect("expected transactions.jsonl");
    for line in history.lines() {
        let transaction: Transaction = serde_json::from_str(line).expect("expected a transaction");
        if transaction.status != "SUCCESS"
            || !matches!(
                transaction.kind.as_str(),
                "DATA_CONTRACT_CREATE" | "DATA_CONTRACT_UPDATE"
            )
        {
            continue;
        }
        // A node of protocol version 15 holds a contract of an earlier version as that
        // version stored it, which no later version than 15 can store: the nearest is 14
        let protocol_version = protocol_version_at(transaction.height()).clamp(14, 15);
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected a known protocol version");
        let format: Option<DataContractInSerializationFormat> = transaction
            .data
            .as_deref()
            .and_then(|data| decode(data, Encoding::Base64).ok())
            .and_then(|bytes| StateTransition::deserialize_from_bytes_untrusted(&bytes).ok())
            .and_then(|state_transition| match state_transition {
                StateTransition::DataContractCreate(create) => Some(create.data_contract().clone()),
                StateTransition::DataContractUpdate(update) => Some(update.data_contract().clone()),
                _ => None,
            });
        // The upgrade to protocol version 12 rewrote the contracts stored before it without
        // the document schema keys its meta-schema does not know
        let format = format.map(|mut format| {
            if protocol_version_at(transaction.height()) < 12 {
                if let Ok(schemas) = format.document_schemas_mut() {
                    for schema in schemas.values_mut() {
                        strip_unknown_properties_from_document_schema(schema);
                    }
                }
            }
            format
        });
        let contract = format.and_then(|format| {
            DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
                .ok()
        });
        let Some(contract) = contract else {
            skipped += 1;
            continue;
        };
        // The revisions of a contract keeping its history are keyed by their block's time
        let time_ms = transaction
            .block_time_ms()
            .unwrap_or(last_time_ms + 1)
            .max(last_time_ms + 1);
        last_time_ms = time_ms;
        let applied = platform.drive.apply_contract(
            &contract,
            BlockInfo {
                time_ms,
                height: transaction.height(),
                core_height: 1,
                epoch: Epoch::new(0).expect("expected an epoch"),
            },
            true,
            Some(Cow::Owned(StorageFlags::new_single_epoch(
                0,
                Some(contract.owner_id().to_buffer()),
            ))),
            None,
            platform_version,
        );
        match applied {
            Ok(_) => stored += 1,
            Err(_) => skipped += 1,
        }
    }
    platform.drive.cache.data_contracts.clear();
    (stored, skipped)
}

fn corpus() -> Option<PathBuf> {
    std::env::var_os("PLATFORM_HISTORY_CORPUS").map(PathBuf::from)
}

#[test]
#[ignore = "measures the first block of protocol version 16 on a network's contracts: set \
            PLATFORM_HISTORY_CORPUS"]
fn should_measure_the_first_block_of_protocol_version_16_on_the_contracts_of_a_network() {
    let directory = corpus().expect("expected PLATFORM_HISTORY_CORPUS");
    let mut networks: Vec<PathBuf> = std::fs::read_dir(&directory)
        .expect("expected the corpus directory")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("transactions.jsonl").is_file())
        .collect();
    networks.sort();
    assert!(!networks.is_empty(), "no network under {directory:?}");
    for network in networks {
        let name = network
            .file_name()
            .expect("expected a network directory")
            .to_string_lossy()
            .into_owned();
        let platform = platform_at_15();
        let (stored, skipped) = store_history(&platform, &network);
        println!("{name}: stored {stored} contract writes, could not store {skipped}");
        let cost = activate_16(&platform);
        report(&name, &cost);
    }
}
