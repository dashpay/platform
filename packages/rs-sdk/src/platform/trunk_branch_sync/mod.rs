//! Shared trunk/branch tree-scan algorithm for privacy-preserving synchronization.
//!
//! This module extracts the common iterative pattern used by both nullifier sync
//! and address balance sync.  Both follow the same algorithm:
//!
//! 1. **Trunk query** -- fetch the top-level snapshot of a Merkle tree.
//! 2. **Process trunk result** -- classify each target key as *found*, *absent*,
//!    or *needs deeper query* (traced to a leaf subtree).
//! 3. **Iterative branch queries** -- for leaves that still have unresolved keys,
//!    apply privacy adjustment, batch branch queries with concurrency control,
//!    and process results.  Repeat until all keys are resolved or the iteration
//!    limit is reached.
//!
//! Concrete sync modules implement [`TrunkBranchSyncOps`] to plug in their
//! specific trunk/branch request construction, result processing, and depth
//! limits, then call [`run_full_tree_scan`] to execute the shared algorithm.
//!
//! The [`KeyLeafTracker`] and [`get_privacy_adjusted_leaves`] helpers are also
//! exported from here for use by both modules.

#[cfg(all(test, feature = "mocks"))]
mod ancestor_query_tests;
mod tracker;

pub use tracker::KeyLeafTracker;

use crate::error::Error;
use crate::sdk::verifier_version;
use crate::Sdk;
use dpp::version::PlatformVersion;
use drive::grovedb::{
    calculate_max_tree_depth_from_count, GroveBranchQueryResult, GroveTrunkQueryResult, LeafInfo,
};
use futures::stream::{FuturesUnordered, StreamExt};
use rs_dapi_client::RequestSettings;
use std::collections::{BTreeMap, BTreeSet};
use tracing::{debug, warn};

/// Alias for leaf boundary keys used in trunk/branch queries.
pub type LeafBoundaryKey = Vec<u8>;

/// Result of a trunk query: the Merkle tree result together with blockchain metadata.
pub struct TrunkQueryResponse {
    /// The trunk tree result containing elements and leaf keys.
    pub trunk: GroveTrunkQueryResult,
    /// The block height at which the tree snapshot was taken.
    pub height: u64,
    /// The block time in milliseconds since epoch.
    pub block_time_ms: u64,
    /// Protocol version authenticated by the trunk proof's quorum signature.
    pub protocol_version: u32,
}

/// Parameters for a single branch query.
#[derive(Clone)]
pub struct BranchQueryParams {
    /// The leaf boundary key identifying which subtree to fetch.
    pub key: LeafBoundaryKey,
    /// How many levels deep to fetch from the leaf.
    pub depth: u32,
    /// Expected root hash of the subtree (for proof verification).
    pub expected_hash: [u8; 32],
    /// Block height checkpoint (must match the trunk query's height).
    pub checkpoint_height: u64,
}

// ── Trait ────────────────────────────────────────────────────────────

/// Operations that parameterize the trunk/branch tree-scan algorithm.
///
/// Each concrete sync module (nullifiers, address balances) implements this
/// trait to supply its specific query construction, result processing, and
/// depth limits.
///
/// # Associated types
///
/// - [`Context`](Self::Context) carries module-specific mutable state (result
///   sets, providers, lookup maps) through the algorithm.
/// - [`BranchQueryConfig`](Self::BranchQueryConfig) holds immutable parameters
///   needed for branch query construction that must be sent to async tasks
///   (e.g. `pool_type` / `pool_identifier` for nullifiers).
#[allow(async_fn_in_trait)]
pub trait TrunkBranchSyncOps {
    /// Module-specific mutable context carried through the scan.
    ///
    /// For addresses: holds `(&mut P, &mut HashMap, &mut AddressSyncResult)`.
    type Context<'a>: Send
    where
        Self: 'a;

    /// Immutable configuration extracted from the context before spawning
    /// parallel branch queries.  Must be cheaply cloneable and `Send + Sync`.
    ///
    /// For nullifiers: `(u32, Option<[u8; 32]>)` (pool_type, pool_identifier).
    /// For addresses: `()`.
    type BranchQueryConfig: Clone + Send + Sync + 'static;

    // ── Trunk query ──────────────────────────────────────────────

    /// Execute the trunk query and return the tree result with blockchain metadata.
    async fn execute_trunk_query(
        sdk: &Sdk,
        settings: RequestSettings,
        context: &mut Self::Context<'_>,
    ) -> Result<TrunkQueryResponse, Error>;

    // ── Trunk result processing ──────────────────────────────────

    /// Process the trunk query result: classify each target key as found,
    /// absent, or needing a deeper branch query.
    ///
    /// Implementations iterate over their target keys and call the
    /// appropriate methods on `tracker` for keys that trace to leaf subtrees.
    ///
    /// Async so implementations can await `AddressProvider` callbacks that
    /// mutate internal state (e.g. acquiring async locks).
    async fn process_trunk_result(
        trunk_result: &GroveTrunkQueryResult,
        context: &mut Self::Context<'_>,
        tracker: &mut KeyLeafTracker,
    ) -> Result<(), Error>;

    // ── Branch query config ──────────────────────────────────────

    /// Extract the branch query configuration from the context.
    ///
    /// Called once before the branch query loop begins. The returned value
    /// is cloned into each parallel branch query task.
    fn branch_query_config(context: &Self::Context<'_>) -> Self::BranchQueryConfig;

    // ── Branch query ─────────────────────────────────────────────

    /// Execute a single branch query and return the verified result.
    ///
    /// The `config` parameter carries module-specific data needed to
    /// construct the request (e.g. pool config for nullifiers).
    async fn execute_single_branch_query(
        sdk: &Sdk,
        config: &Self::BranchQueryConfig,
        params: BranchQueryParams,
        settings: RequestSettings,
        platform_version: &PlatformVersion,
    ) -> Result<GroveBranchQueryResult, Error>;

    // ── Branch result processing ─────────────────────────────────

    /// Process a branch query result for one leaf: classify each target key
    /// the tracker holds under `leaf_key` as found, absent, or needing a
    /// deeper query.
    ///
    /// `branch_result` answers for that leaf, but it is not always the
    /// branch under `leaf_key` itself: for a leaf with too few elements the
    /// scan asks for an ancestor's branch instead ([`BranchQueryPlan`]), and
    /// hands that result in once for each leaf it stood for. So an
    /// implementation looks its targets up by `leaf_key`
    /// ([`KeyLeafTracker::keys_for_leaf`]) and reads what the result holds
    /// for each, and does not assume the result's root is `leaf_key`.
    ///
    /// Async so implementations can await `AddressProvider` callbacks that
    /// mutate internal state (e.g. acquiring async locks).
    async fn process_branch_result(
        branch_result: &GroveBranchQueryResult,
        leaf_key: &[u8],
        context: &mut Self::Context<'_>,
        tracker: &mut KeyLeafTracker,
    ) -> Result<(), Error>;

    // ── Depth limits ─────────────────────────────────────────────

    /// Return `(min_query_depth, max_query_depth)` from the platform version.
    fn depth_limits(platform_version: &PlatformVersion) -> (u8, u8);

    // ── Post-iteration hook ──────────────────────────────────────

    /// Called after each branch iteration completes.
    ///
    /// This allows the address sync module to extend pending addresses
    /// (gap-limit behavior) and add newly pending keys to the tracker.
    /// The default implementation does nothing.
    ///
    /// Async so implementations can await provider queries that resolve from
    /// an async store (though the default provided here is a no-op).
    async fn after_branch_iteration(
        _trunk_result: &GroveTrunkQueryResult,
        _context: &mut Self::Context<'_>,
        _tracker: &mut KeyLeafTracker,
    ) {
    }

    // ── Metrics hooks ────────────────────────────────────────────

    /// Increment the branch query count in the context's metrics.
    fn on_branch_query(context: &mut Self::Context<'_>);

    /// Record a branch query failure in the context's metrics.
    fn on_branch_failure(context: &mut Self::Context<'_>);

    /// Add to the total elements seen count in the context's metrics.
    fn on_elements_seen(context: &mut Self::Context<'_>, count: usize);

    /// Set the iteration count in the context's metrics.
    fn on_iteration(context: &mut Self::Context<'_>, iteration: usize);

    /// Set the checkpoint height in the context's result.
    fn set_checkpoint_height(context: &mut Self::Context<'_>, height: u64);
}

// ── Shared algorithm ─────────────────────────────────────────────────

/// Run the full trunk/branch tree scan.
///
/// Returns `(checkpoint_height, block_time_ms)` from the trunk query.
///
/// # Type Parameters
/// - `Ops`: The concrete sync operations (nullifier or address).
pub async fn run_full_tree_scan<Ops: TrunkBranchSyncOps>(
    sdk: &Sdk,
    min_privacy_count: u64,
    max_iterations: usize,
    max_concurrent: usize,
    request_settings: RequestSettings,
    context: &mut Ops::Context<'_>,
) -> Result<(u64, u64), Error> {
    // Step 1: Execute trunk query
    let trunk_response = Ops::execute_trunk_query(sdk, request_settings, context).await?;
    let TrunkQueryResponse {
        trunk: trunk_result,
        height: checkpoint_height,
        block_time_ms,
        protocol_version,
    } = trunk_response;
    // Branch responses have no signed metadata; this trunk authenticates their
    // roots. The node builds proofs with its current version, while the signed
    // metadata names the checkpoint's version. Address item-row encoding is
    // compatible across these versions. Revisit this choice if item-row proof
    // encoding, the address tree's item-only structure, or branch verification
    // method versions or depth bounds change.
    let platform_version = verifier_version(sdk.version(), protocol_version);
    Ops::set_checkpoint_height(context, checkpoint_height);

    // Step 2: Process trunk result
    let mut tracker = KeyLeafTracker::new();
    Ops::process_trunk_result(&trunk_result, context, &mut tracker).await?;

    // Step 3: Iterative branch queries
    let (min_query_depth, max_query_depth) = Ops::depth_limits(platform_version);
    let branch_config = Ops::branch_query_config(context);

    // Leaves whose targets an ancestor's branch did not move: they are
    // asked for by their own key from then on, so the scan goes on.
    let mut ask_directly: BTreeSet<LeafBoundaryKey> = BTreeSet::new();

    let mut iterations = 0;
    while !tracker.is_empty() && iterations < max_iterations {
        iterations += 1;
        Ops::on_iteration(context, iterations);

        let queries = plan_branch_queries(
            &tracker,
            &trunk_result,
            min_privacy_count,
            min_query_depth,
            max_query_depth,
            &ask_directly,
        );

        if queries.is_empty() {
            break;
        }

        debug!(
            "Iteration {}: querying {} leaves for {} remaining keys",
            iterations,
            queries.len(),
            tracker.remaining_count()
        );

        let branch_results = execute_branch_queries_parallel::<Ops>(
            sdk,
            &branch_config,
            &queries,
            checkpoint_height,
            context,
            max_concurrent,
            request_settings,
            platform_version,
        )
        .await?;

        for (query, branch_result) in branch_results {
            // The result answers for every leaf the query stood for: the
            // leaf of that key, or the leaves an ancestor was asked for in
            // place of. Their targets are registered under the leaves, not
            // under the key that was asked for.
            for leaf_key in &query.leaves {
                Ops::process_branch_result(&branch_result, leaf_key, context, &mut tracker).await?;
                // An ancestor's branch can end before it reaches below the
                // leaf, and then leaves the leaf's targets where they were.
                if *leaf_key != query.key && tracker.has_keys_for_leaf(leaf_key) {
                    ask_directly.insert(leaf_key.clone());
                }
            }
            Ops::on_elements_seen(context, branch_result.elements.len());
        }

        // Post-iteration hook (gap-limit extension for addresses)
        Ops::after_branch_iteration(&trunk_result, context, &mut tracker).await;
    }

    if iterations >= max_iterations {
        warn!(
            "Sync reached max iterations ({}) with {} keys remaining",
            max_iterations,
            tracker.remaining_count()
        );
    }

    Ok((checkpoint_height, block_time_ms))
}

// ── Query depth ──────────────────────────────────────────────────────

/// The depth to ask for when querying the branch under a leaf of about
/// `count` elements directly: the deepest an AVL tree of that many elements
/// can be, clamped to `[min_query_depth, max_query_depth]`. A count of 0
/// (unknown) gives `min_query_depth`.
///
/// Crate-internal: `clamp` panics when `min_query_depth > max_query_depth`,
/// and both callers pass a platform version's address-funds depth limits.
/// `address_sync::address_branch_query_depth` is the public form.
pub(crate) fn direct_leaf_query_depth(count: u64, min_query_depth: u8, max_query_depth: u8) -> u8 {
    calculate_max_tree_depth_from_count(count).clamp(min_query_depth, max_query_depth)
}

// ── Privacy-adjusted leaves ──────────────────────────────────────────

/// One branch query of a scan iteration: the subtree to ask for, and the leaves whose
/// target keys its answer resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchQueryPlan {
    /// The key of the subtree to ask for: a leaf's own key, or the key of an ancestor asked
    /// for in place of leaves with too few elements.
    pub key: LeafBoundaryKey,
    /// The hash and element count of that subtree.
    pub info: LeafInfo,
    /// How many levels to ask for, within the query depth limits.
    pub depth: u8,
    /// The leaves the query stands for, in key order: `key` itself when that leaf is asked
    /// for directly, and every leaf `key` is asked for in place of. The tracker holds the
    /// target keys under these, so the answer is processed once for each.
    pub leaves: Vec<LeafBoundaryKey>,
}

/// Get privacy-adjusted leaves to query.
///
/// For leaves with element count below `min_privacy_count`, find an ancestor
/// in the trunk result that has sufficient count, so the server cannot
/// distinguish which specific key is being queried.
///
/// Returns `(leaf_key, leaf_info, clamped_depth)` tuples: the subtree to ask
/// for, which is the leaf's own or an ancestor's. It does not say which
/// leaves an ancestor query stands for, which a caller needs to apply the
/// answer to them; [`plan_branch_queries`] does.
pub fn get_privacy_adjusted_leaves(
    tracker: &KeyLeafTracker,
    trunk_result: &GroveTrunkQueryResult,
    min_privacy_count: u64,
    min_query_depth: u8,
    max_query_depth: u8,
) -> Vec<(LeafBoundaryKey, LeafInfo, u8)> {
    plan_branch_queries(
        tracker,
        trunk_result,
        min_privacy_count,
        min_query_depth,
        max_query_depth,
        &BTreeSet::new(),
    )
    .into_iter()
    .map(|query| (query.key, query.info, query.depth))
    .collect()
}

/// Plans the branch queries of one scan iteration: one for each leaf that
/// still has unresolved target keys, with the privacy adjustment of
/// [`get_privacy_adjusted_leaves`].
///
/// For leaves with element count below `min_privacy_count`, find an ancestor
/// in the trunk result that has sufficient count, so the server cannot
/// distinguish which specific key is being queried. Several leaves under one
/// ancestor make one query, which names each of them
/// ([`BranchQueryPlan::leaves`]).
///
/// A leaf in `ask_directly` is asked for by its own key whatever its count:
/// an ancestor's branch was tried for it and left its targets where they
/// were.
pub fn plan_branch_queries(
    tracker: &KeyLeafTracker,
    trunk_result: &GroveTrunkQueryResult,
    min_privacy_count: u64,
    min_query_depth: u8,
    max_query_depth: u8,
    ask_directly: &BTreeSet<LeafBoundaryKey>,
) -> Vec<BranchQueryPlan> {
    let active_leaves = tracker.active_leaves();

    // One query per deduplicated key. When multiple leaves map to the same
    // ancestor, we must use the deepest required depth so that all target
    // keys can be resolved, and remember each leaf the query stands for.
    let mut best: BTreeMap<LeafBoundaryKey, BranchQueryPlan> = BTreeMap::new();
    let mut plan = |key: LeafBoundaryKey, info: LeafInfo, depth: u8, leaf: LeafBoundaryKey| {
        let query = best.entry(key.clone()).or_insert(BranchQueryPlan {
            key,
            info,
            depth,
            leaves: Vec::new(),
        });
        query.depth = query.depth.max(depth);
        query.leaves.push(leaf);
    };

    for (leaf_key, info) in active_leaves {
        let count = info.count.unwrap_or(0);
        let clamped_depth = direct_leaf_query_depth(count, min_query_depth, max_query_depth);

        if count >= min_privacy_count || ask_directly.contains(&leaf_key) {
            plan(leaf_key.clone(), info, clamped_depth, leaf_key);
        } else if let Some((levels_up, ancestor_count, ancestor_key, ancestor_hash)) =
            trunk_result.get_ancestor(&leaf_key, min_privacy_count)
        {
            let depth = calculate_max_tree_depth_from_count(count)
                .saturating_sub(levels_up)
                .clamp(min_query_depth, max_query_depth);
            let ancestor_info = LeafInfo {
                hash: ancestor_hash,
                count: Some(ancestor_count),
            };
            plan(ancestor_key, ancestor_info, depth, leaf_key);
        } else {
            // No suitable ancestor found, use the leaf anyway
            plan(leaf_key.clone(), info, clamped_depth, leaf_key);
        }
    }

    best.into_values().collect()
}

// ── Parallel branch execution ────────────────────────────────────────

/// Execute branch queries in parallel with concurrency limiting.
///
/// The `branch_config` carries immutable data needed by each branch query
/// (cloned into each spawned future). The `context` is only used for metrics
/// updates in the main task after futures complete.
#[allow(clippy::too_many_arguments)]
async fn execute_branch_queries_parallel<Ops: TrunkBranchSyncOps>(
    sdk: &Sdk,
    branch_config: &Ops::BranchQueryConfig,
    queries: &[BranchQueryPlan],
    checkpoint_height: u64,
    context: &mut Ops::Context<'_>,
    max_concurrent: usize,
    settings: RequestSettings,
    platform_version: &PlatformVersion,
) -> Result<Vec<(BranchQueryPlan, GroveBranchQueryResult)>, Error> {
    let mut futures = FuturesUnordered::new();
    let mut results = Vec::new();

    for query in queries.iter().cloned() {
        let sdk = sdk.clone();
        let config = branch_config.clone();
        let params = BranchQueryParams {
            key: query.key.clone(),
            depth: query.depth as u32,
            expected_hash: query.info.hash,
            checkpoint_height,
        };

        futures.push(async move {
            Ops::execute_single_branch_query(&sdk, &config, params, settings, platform_version)
                .await
                .map(|result| (query, result))
        });

        // Limit concurrency
        if futures.len() >= max_concurrent {
            if let Some(result) = futures.next().await {
                match result {
                    Ok((key, branch_result)) => {
                        Ops::on_branch_query(context);
                        results.push((key, branch_result));
                    }
                    Err(e) => {
                        warn!("Branch query failed: {:?}", e);
                        Ops::on_branch_failure(context);
                    }
                }
            }
        }
    }

    // Collect remaining futures
    while let Some(result) = futures.next().await {
        match result {
            Ok((key, branch_result)) => {
                Ops::on_branch_query(context);
                results.push((key, branch_result));
            }
            Err(e) => {
                warn!("Branch query failed: {:?}", e);
                Ops::on_branch_failure(context);
            }
        }
    }

    Ok(results)
}
