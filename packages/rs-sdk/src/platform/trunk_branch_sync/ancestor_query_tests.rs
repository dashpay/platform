//! The tree scan when it asks for an ancestor in place of a small leaf.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use dpp::version::PlatformVersion;
use drive::grovedb::{
    Element, GroveBranchQueryResult, GroveTrunkQueryResult, LeafInfo, MerkProofNode,
};
use grovedb_merk::proofs::tree::{Child, Tree};
use rs_dapi_client::RequestSettings;

use super::{
    get_privacy_adjusted_leaves, plan_branch_queries, run_full_tree_scan, BranchQueryParams,
    BranchQueryPlan, KeyLeafTracker, TrunkBranchSyncOps, TrunkQueryResponse,
};
use crate::{Error, Sdk, SdkBuilder};

/// Fewer elements than this under a leaf, and the scan asks for an ancestor instead.
const MIN_PRIVACY_COUNT: u64 = 32;
const MAX_ITERATIONS: usize = 5;

/// What a scan did: the keys it asked branches for, and the target keys it resolved.
#[derive(Default)]
struct Observed {
    queried: Vec<Vec<u8>>,
    found: Vec<Vec<u8>>,
    absent: Vec<Vec<u8>>,
}

type Shared = Arc<Mutex<Observed>>;

/// A node of a trunk's tree that counts `count` elements under it.
fn counted(key: u8, count: u64, left: Option<Tree>, right: Option<Tree>) -> Tree {
    let child = |tree: Tree| Child {
        hash: tree.hash().unwrap(),
        tree: Box::new(tree),
    };
    let mut node: Tree = MerkProofNode::KVCount(vec![key], vec![key], count).into();
    node.left = left.map(child);
    node.right = right.map(child);
    node
}

/// What a trunk records of a leaf it stops at.
fn leaf_info(leaf: &Tree, count: u64) -> LeafInfo {
    LeafInfo {
        hash: leaf.hash().unwrap(),
        count: Some(count),
    }
}

/// A trunk whose tree is the key 50 at the root, counting 100 elements; under it to the left
/// 20, counting 40, with 10 to its left, counting `leaf_count`, and 30 to its right, counting
/// 6; and 60 to the root's right, counting 50. 10, 30 and 60 are the leaves the trunk stops
/// at: what lies under them takes a branch query.
fn trunk(leaf_count: u64) -> GroveTrunkQueryResult {
    let small_leaf = counted(10, leaf_count, None, None);
    let other_small_leaf = counted(30, 6, None, None);
    let large_leaf = counted(60, 50, None, None);
    let leaf_keys = BTreeMap::from([
        (vec![10], leaf_info(&small_leaf, leaf_count)),
        (vec![30], leaf_info(&other_small_leaf, 6)),
        (vec![60], leaf_info(&large_leaf, 50)),
    ]);
    let ancestor = counted(20, 40, Some(small_leaf), Some(other_small_leaf));
    GroveTrunkQueryResult {
        elements: BTreeMap::new(),
        leaf_keys,
        chunk_depths: vec![],
        max_tree_depth: 3,
        tree: counted(50, 100, Some(ancestor), Some(large_leaf)),
    }
}

/// A scan for the target keys in `TARGETS`, whose branch queries answer with what
/// [`branch_elements`] holds under the key asked for. It handles a branch result the way the
/// address sync does: by the target keys the tracker holds for the leaf it is told the result
/// answers for.
///
/// With `ANCESTOR_STOPS_AT_LEAF`, the branch of the ancestor 20 ends at the leaf 10 without
/// what lies under it, as a branch asked for at too small a depth does.
struct Scan<const LEAF_COUNT: u64, const ANCESTOR_STOPS_AT_LEAF: bool>;

/// The target keys: 5 lies under the leaf 10 and exists, 7 lies under it and does not, 70
/// lies under the leaf 60 and exists.
const TARGETS: [u8; 3] = [5, 7, 70];

/// The elements a branch query returns when asked for the subtree under a key.
fn branch_elements(queried: &[u8]) -> Vec<u8> {
    match queried {
        // The leaf itself, or its ancestor: either way the answer holds 5 and not 7.
        [10] | [20] => vec![5],
        [60] => vec![70],
        other => panic!("a branch query for {other:?}, which no plan should make"),
    }
}

impl<const LEAF_COUNT: u64, const ANCESTOR_STOPS_AT_LEAF: bool> TrunkBranchSyncOps
    for Scan<LEAF_COUNT, ANCESTOR_STOPS_AT_LEAF>
{
    type Context<'a> = Shared;
    type BranchQueryConfig = Shared;

    async fn execute_trunk_query(
        sdk: &Sdk,
        _: RequestSettings,
        _: &mut Self::Context<'_>,
    ) -> Result<TrunkQueryResponse, Error> {
        Ok(TrunkQueryResponse {
            trunk: trunk(LEAF_COUNT),
            height: 1,
            block_time_ms: 1,
            protocol_version: sdk.version().protocol_version,
        })
    }

    async fn process_trunk_result(
        trunk_result: &GroveTrunkQueryResult,
        _: &mut Self::Context<'_>,
        tracker: &mut KeyLeafTracker,
    ) -> Result<(), Error> {
        for target in TARGETS {
            let (leaf, info) = trunk_result
                .trace_key_to_leaf(&[target])
                .expect("every target lies under a leaf");
            tracker.add_key(vec![target], leaf, info);
        }
        Ok(())
    }

    fn branch_query_config(context: &Self::Context<'_>) -> Self::BranchQueryConfig {
        context.clone()
    }

    async fn execute_single_branch_query(
        _: &Sdk,
        config: &Self::BranchQueryConfig,
        params: BranchQueryParams,
        _: RequestSettings,
        _: &PlatformVersion,
    ) -> Result<GroveBranchQueryResult, Error> {
        config
            .lock()
            .expect("observations")
            .queried
            .push(params.key.clone());
        if ANCESTOR_STOPS_AT_LEAF && params.key == [20] {
            // The ancestor's branch down to the leaf 10 and no further: the leaf is where
            // this branch stops too.
            let leaf = counted(10, LEAF_COUNT, None, None);
            return Ok(GroveBranchQueryResult {
                elements: BTreeMap::new(),
                leaf_keys: BTreeMap::from([(vec![10], leaf_info(&leaf, LEAF_COUNT))]),
                branch_root_hash: params.expected_hash,
                tree: counted(20, 40, Some(leaf), None),
            });
        }
        Ok(GroveBranchQueryResult {
            elements: branch_elements(&params.key)
                .into_iter()
                .map(|key| (vec![key], Element::new_item(vec![key])))
                .collect(),
            leaf_keys: BTreeMap::new(),
            branch_root_hash: params.expected_hash,
            tree: MerkProofNode::Hash(params.expected_hash).into(),
        })
    }

    async fn process_branch_result(
        branch_result: &GroveBranchQueryResult,
        queried_leaf_key: &[u8],
        context: &mut Self::Context<'_>,
        tracker: &mut KeyLeafTracker,
    ) -> Result<(), Error> {
        let mut observed = context.lock().expect("observations");
        for target in tracker.keys_for_leaf(queried_leaf_key) {
            if branch_result.elements.contains_key(&target) {
                observed.found.push(target.clone());
            } else if let Some((deeper_leaf, info)) = branch_result.trace_key_to_leaf(&target) {
                tracker.update_leaf(&target, deeper_leaf, info);
                continue;
            } else {
                observed.absent.push(target.clone());
            }
            tracker.key_found(&target);
        }
        Ok(())
    }

    fn depth_limits(_: &PlatformVersion) -> (u8, u8) {
        (1, 8)
    }
    fn on_branch_query(_: &mut Self::Context<'_>) {}
    fn on_branch_failure(_: &mut Self::Context<'_>) {
        panic!("a branch query failed");
    }
    fn on_elements_seen(_: &mut Self::Context<'_>, _: usize) {}
    fn on_iteration(_: &mut Self::Context<'_>, _: usize) {}
    fn set_checkpoint_height(_: &mut Self::Context<'_>, _: u64) {}
}

async fn scan<const LEAF_COUNT: u64, const ANCESTOR_STOPS_AT_LEAF: bool>() -> Observed {
    let sdk = SdkBuilder::new_mock().build().expect("a mock sdk");
    let mut observed = Shared::default();
    run_full_tree_scan::<Scan<LEAF_COUNT, ANCESTOR_STOPS_AT_LEAF>>(
        &sdk,
        MIN_PRIVACY_COUNT,
        MAX_ITERATIONS,
        // One branch query at a time, so the order they are observed in is the order they
        // were planned in.
        1,
        RequestSettings::default(),
        &mut observed,
    )
    .await
    .expect("the scan succeeds");
    let mut observed = std::mem::take(&mut *observed.lock().expect("observations"));
    observed.found.sort();
    observed
}

/// A leaf with enough elements under it is asked for by its own key, and what the branch
/// holds for the targets under it is taken.
#[tokio::test]
async fn should_resolve_the_targets_under_a_leaf_asked_for_by_its_own_key() {
    let observed = scan::<40, false>().await;
    assert_eq!(observed.queried, vec![vec![10], vec![60]]);
    assert_eq!(observed.found, vec![vec![5], vec![70]]);
    assert_eq!(observed.absent, vec![vec![7]]);
}

/// A leaf with fewer elements than the privacy threshold is not asked for by its own key: the
/// scan asks for an ancestor with enough, so the node cannot tell which key is wanted. What
/// that branch holds answers for the targets under the leaf all the same.
#[tokio::test]
async fn should_resolve_the_targets_under_a_small_leaf_from_its_ancestors_branch() {
    let observed = scan::<5, false>().await;
    assert_eq!(
        observed.queried,
        vec![vec![20], vec![60]],
        "the ancestor is asked for in place of the small leaf, once"
    );
    assert_eq!(observed.found, vec![vec![5], vec![70]]);
    assert_eq!(observed.absent, vec![vec![7]]);
}

/// An ancestor's branch can end before it reaches below the leaf, and then says nothing of the
/// targets under it. The scan does not ask for the ancestor again and again: it asks for the
/// leaf by its own key next, and resolves the targets.
#[tokio::test]
async fn should_ask_for_a_small_leaf_by_its_own_key_when_its_ancestors_branch_stops_short() {
    let observed = scan::<5, true>().await;
    assert_eq!(
        observed.queried,
        vec![vec![20], vec![60], vec![10]],
        "the ancestor once, then the leaf itself"
    );
    assert_eq!(observed.found, vec![vec![5], vec![70]]);
    assert_eq!(observed.absent, vec![vec![7]]);
}

/// A tracker with one target key under each of the trunk's three leaves.
fn tracker_of(trunk: &GroveTrunkQueryResult) -> KeyLeafTracker {
    let mut tracker = KeyLeafTracker::new();
    for target in [5, 35, 70] {
        let (leaf, info) = trunk
            .trace_key_to_leaf(&[target])
            .expect("every target lies under a leaf");
        tracker.add_key(vec![target], leaf, info);
    }
    tracker
}

/// Two small leaves under one ancestor make one query, which names both of them: the answer
/// is for the targets under each. A leaf with enough elements is asked for by its own key and
/// stands for itself.
#[test]
fn should_name_every_leaf_an_ancestor_is_asked_for_in_place_of() {
    let trunk = trunk(5);
    let tracker = tracker_of(&trunk);

    let queries = plan_branch_queries(&tracker, &trunk, MIN_PRIVACY_COUNT, 1, 8, &BTreeSet::new());

    let ancestor = trunk
        .get_ancestor(&[10], MIN_PRIVACY_COUNT)
        .expect("the small leaf has an ancestor with enough elements");
    assert_eq!((ancestor.1, ancestor.2.as_slice()), (40, [20].as_slice()));
    assert_eq!(
        queries
            .iter()
            .map(|query| (query.key.clone(), query.leaves.clone()))
            .collect::<Vec<_>>(),
        vec![
            (vec![20], vec![vec![10], vec![30]]),
            (vec![60], vec![vec![60]]),
        ]
    );
    assert_eq!(
        queries[0],
        BranchQueryPlan {
            key: vec![20],
            info: LeafInfo {
                hash: ancestor.3,
                count: Some(40),
            },
            depth: queries[0].depth,
            leaves: vec![vec![10], vec![30]],
        },
        "the query carries the ancestor's hash and count, not a leaf's"
    );

    // The older form of the plan: the same subtrees to ask for, without the leaves.
    assert_eq!(
        get_privacy_adjusted_leaves(&tracker, &trunk, MIN_PRIVACY_COUNT, 1, 8),
        queries
            .iter()
            .map(|query| (query.key.clone(), query.info, query.depth))
            .collect::<Vec<_>>()
    );
}

/// A leaf an ancestor's branch was tried for without moving its targets is asked for by its
/// own key, while the other small leaf under the same ancestor still goes through it.
#[test]
fn should_ask_directly_for_a_leaf_it_is_told_to() {
    let trunk = trunk(5);
    let tracker = tracker_of(&trunk);

    let queries = plan_branch_queries(
        &tracker,
        &trunk,
        MIN_PRIVACY_COUNT,
        1,
        8,
        &BTreeSet::from([vec![10]]),
    );

    assert_eq!(
        queries
            .iter()
            .map(|query| (query.key.clone(), query.leaves.clone()))
            .collect::<Vec<_>>(),
        vec![
            (vec![10], vec![vec![10]]),
            (vec![20], vec![vec![30]]),
            (vec![60], vec![vec![60]]),
        ]
    );
}
