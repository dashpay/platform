//! The address tree keys an address by its type byte and its hash: 21 bytes for a `P2pkh` or
//! a `P2sh` address, 33 for a `P2pqkh` or a `P2pqsh` one. The SDK's scan works on those key
//! bytes, and nothing in it is written for one length. This runs it over a tree that holds
//! both, large enough that the trunk does not answer for every address: the scan has to trace
//! a key to the leaf its branch hangs from, plan the branch queries, and read the branches.
//!
//! Drive builds the tree, takes a checkpoint, and proves each trunk and branch query; the
//! proofs are verified with the verifier the SDK uses. What runs from the SDK is its scan
//! loop (`run_full_tree_scan`), its tracker of keys and leaves and its query planner. The
//! handling of a trunk or a branch result below is this test's own, written as the SDK's
//! address sync writes it: an address is found in the result, traced to a deeper leaf, or
//! proven absent. The transport (gRPC requests, retries) is not exercised.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dash_sdk::dpp::address_funds::PlatformAddress;
use dash_sdk::dpp::block::block_info::BlockInfo;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::trunk_branch_sync::{
    run_full_tree_scan, BranchQueryParams, KeyLeafTracker, TrunkBranchSyncOps, TrunkQueryResponse,
};
use dash_sdk::{Error, Sdk, SdkBuilder};
use drive::drive::{Checkpoint, CheckpointInfo, Drive};
use drive::grovedb::{Element, GroveBranchQueryResult, GroveDb, GroveTrunkQueryResult};
use drive::util::batch::drive_op_batch::{AddressFundsOperationType, DriveOperation};
use drive::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use rs_dapi_client::RequestSettings;

/// The height the test's one checkpoint is filed under.
const CHECKPOINT_HEIGHT: u64 = 1;

/// How many addresses of each kind the tree holds. The trunk answers for at most a few
/// hundred elements, so most of these sit below it.
const ADDRESSES_OF_EACH_KIND: u32 = 1500;

fn hash<const N: usize>(index: u32, salt: u8) -> [u8; N] {
    // Spread over the key space: sequential keys would fill one corner of the tree.
    let mut out = [0u8; N];
    let mut state = (u64::from(index) << 8 | u64::from(salt)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    for byte in out.iter_mut() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = (state >> 32) as u8;
    }
    out
}

fn p2pkh(index: u32) -> PlatformAddress {
    PlatformAddress::P2pkh(hash(index, 1))
}

fn p2pqkh(index: u32) -> PlatformAddress {
    PlatformAddress::P2pqkh(hash(index, 2))
}

fn balance_of(index: u32) -> u64 {
    1_000 + u64::from(index)
}

/// A Drive whose address tree holds [`ADDRESSES_OF_EACH_KIND`] funded addresses of each kind,
/// with a checkpoint of that state.
fn drive_with_a_mixed_address_tree(platform_version: &PlatformVersion) -> Arc<Drive> {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    let operations = (0..ADDRESSES_OF_EACH_KIND)
        .flat_map(|index| [(p2pkh(index), index), (p2pqkh(index), index)])
        .map(|(address, index)| {
            DriveOperation::AddressFundsOperation(AddressFundsOperationType::SetBalanceToAddress {
                address,
                nonce: 1,
                balance: balance_of(index),
            })
        })
        .collect();
    drive
        .apply_drive_operations(
            operations,
            true,
            &BlockInfo::default(),
            None,
            platform_version,
        )
        .expect("the addresses are stored");

    let checkpoints = tempfile::tempdir().expect("a directory for the checkpoint");
    let path = checkpoints.path().join(CHECKPOINT_HEIGHT.to_string());
    drive
        .grove
        .create_checkpoint(&path)
        .expect("the checkpoint is taken");
    let checkpoint = Checkpoint::new(GroveDb::open(&path).expect("the checkpoint opens"), path);
    drive.checkpoints.store(Arc::new(BTreeMap::from([(
        CHECKPOINT_HEIGHT,
        CheckpointInfo::new(1_000, Arc::new(checkpoint)),
    )])));
    // The checkpoint lives as long as the test process; its directory is the test's to leave.
    std::mem::forget(checkpoints);
    Arc::new(drive)
}

/// What a scan is asked for and what it has learned.
struct Scan {
    drive: Arc<Drive>,
    platform_version: &'static PlatformVersion,
    asked_for: Vec<Vec<u8>>,
    found: BTreeMap<Vec<u8>, Element>,
    absent: BTreeSet<Vec<u8>>,
    branch_queries: usize,
}

fn failed(error: drive::error::Error) -> Error {
    Error::Generic(error.to_string())
}

struct AddressTreeFromDrive;

impl TrunkBranchSyncOps for AddressTreeFromDrive {
    type Context<'a> = Scan;
    type BranchQueryConfig = Arc<Drive>;

    async fn execute_trunk_query(
        _sdk: &Sdk,
        _settings: RequestSettings,
        context: &mut Self::Context<'_>,
    ) -> Result<TrunkQueryResponse, Error> {
        let proof = context
            .drive
            .prove_address_funds_trunk_query(context.platform_version)
            .map_err(failed)?;
        let (_, trunk) = Drive::verify_address_funds_trunk_query(&proof, context.platform_version)
            .map_err(failed)?;
        Ok(TrunkQueryResponse {
            trunk,
            height: CHECKPOINT_HEIGHT,
            block_time_ms: 1_000,
            protocol_version: context.platform_version.protocol_version,
        })
    }

    async fn process_trunk_result(
        trunk: &GroveTrunkQueryResult,
        context: &mut Self::Context<'_>,
        tracker: &mut KeyLeafTracker,
    ) -> Result<(), Error> {
        for key in context.asked_for.clone() {
            if let Some(element) = trunk.elements.get(&key) {
                context.found.insert(key, element.clone());
            } else if let Some((leaf, info)) = trunk.trace_key_to_leaf(&key) {
                tracker.add_key(key, leaf, info);
            } else {
                context.absent.insert(key);
            }
        }
        Ok(())
    }

    fn branch_query_config(context: &Self::Context<'_>) -> Arc<Drive> {
        Arc::clone(&context.drive)
    }

    async fn execute_single_branch_query(
        _sdk: &Sdk,
        drive: &Arc<Drive>,
        params: BranchQueryParams,
        _settings: RequestSettings,
        platform_version: &PlatformVersion,
    ) -> Result<GroveBranchQueryResult, Error> {
        let depth = u8::try_from(params.depth).expect("a depth within a byte");
        let proof = drive
            .prove_address_funds_branch_query(
                params.key.clone(),
                depth,
                params.checkpoint_height,
                platform_version,
            )
            .map_err(failed)?;
        Drive::verify_address_funds_branch_query(
            &proof,
            params.key,
            depth,
            params.expected_hash,
            platform_version,
        )
        .map_err(failed)
    }

    async fn process_branch_result(
        branch: &GroveBranchQueryResult,
        leaf_key: &[u8],
        context: &mut Self::Context<'_>,
        tracker: &mut KeyLeafTracker,
    ) -> Result<(), Error> {
        for key in tracker.keys_for_leaf(leaf_key) {
            if let Some(element) = branch.elements.get(&key) {
                context.found.insert(key.clone(), element.clone());
                tracker.key_found(&key);
            } else if let Some((leaf, info)) = branch.trace_key_to_leaf(&key) {
                tracker.update_leaf(&key, leaf, info);
            } else {
                context.absent.insert(key.clone());
                tracker.key_found(&key);
            }
        }
        Ok(())
    }

    fn depth_limits(platform_version: &PlatformVersion) -> (u8, u8) {
        let address_funds = &platform_version.drive.methods.address_funds;
        (
            address_funds.address_funds_query_min_depth,
            address_funds.address_funds_query_max_depth,
        )
    }

    fn on_branch_query(context: &mut Self::Context<'_>) {
        context.branch_queries += 1;
    }

    fn on_branch_failure(_: &mut Self::Context<'_>) {}

    fn on_elements_seen(_: &mut Self::Context<'_>, _: usize) {}

    fn on_iteration(_: &mut Self::Context<'_>, _: usize) {}

    fn set_checkpoint_height(_: &mut Self::Context<'_>, height: u64) {
        assert_eq!(height, CHECKPOINT_HEIGHT);
    }
}

/// The balance an address tree element holds.
fn balance(element: &Element) -> u64 {
    match element {
        Element::ItemWithSumItem(_, balance, _) => u64::try_from(*balance).expect("a balance"),
        other => panic!("not an address element: {other:?}"),
    }
}

/// A scan asked for addresses of both kinds finds every one the tree holds, with its balance,
/// and proves absent every one it does not hold, whether the address is 20 or 32 bytes long.
/// Most of the addresses sit below the trunk, so the scan resolves them by branch queries.
#[tokio::test(flavor = "multi_thread")]
async fn should_scan_a_tree_that_holds_addresses_of_both_lengths() {
    let platform_version = PlatformVersion::latest();
    let drive = drive_with_a_mixed_address_tree(platform_version);
    let sdk = SdkBuilder::new_mock()
        .with_version(platform_version)
        .build()
        .expect("a mock sdk");

    // Every tenth address of each kind, and as many of each kind that the tree does not hold.
    let held = (0..ADDRESSES_OF_EACH_KIND).step_by(10);
    let not_held = ADDRESSES_OF_EACH_KIND..ADDRESSES_OF_EACH_KIND + 150;
    let expected: BTreeMap<Vec<u8>, u64> = held
        .flat_map(|index| [(p2pkh(index), index), (p2pqkh(index), index)])
        .map(|(address, index)| (address.to_bytes(), balance_of(index)))
        .collect();
    let expected_absent: BTreeSet<Vec<u8>> = not_held
        .flat_map(|index| [p2pkh(index), p2pqkh(index)])
        .map(|address| address.to_bytes())
        .collect();
    assert!(expected.keys().any(|key| key.len() == 21));
    assert!(expected.keys().any(|key| key.len() == 33));

    let mut scan = Scan {
        drive,
        platform_version,
        asked_for: expected
            .keys()
            .chain(expected_absent.iter())
            .cloned()
            .collect(),
        found: BTreeMap::new(),
        absent: BTreeSet::new(),
        branch_queries: 0,
    };
    let config = dash_sdk::platform::address_sync::AddressSyncConfig::default();
    let (checkpoint_height, _) = run_full_tree_scan::<AddressTreeFromDrive>(
        &sdk,
        config.min_privacy_count,
        config.max_iterations,
        config.max_concurrent_requests,
        config.request_settings,
        &mut scan,
    )
    .await
    .expect("the scan runs");

    assert_eq!(checkpoint_height, CHECKPOINT_HEIGHT);
    assert!(
        scan.branch_queries > 0,
        "the tree is larger than the trunk, so the scan asked for branches"
    );
    let found: BTreeMap<Vec<u8>, u64> = scan
        .found
        .iter()
        .map(|(key, element)| (key.clone(), balance(element)))
        .collect();
    let missing_of_length = |length: usize| {
        expected
            .keys()
            .filter(|key| key.len() == length && !found.contains_key(*key))
            .count()
    };
    assert_eq!(
        (missing_of_length(21), missing_of_length(33)),
        (0, 0),
        "addresses the tree holds and the scan did not find, by key length (21, 33)"
    );
    assert_eq!(found, expected);
    assert_eq!(scan.absent, expected_absent);
}
