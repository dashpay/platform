//! Periodic per-identity token state sync coordinator.
//!
//! Self-contained — does not reach into [`PlatformWallet`] or
//! [`WalletManager`]. The manager owns its own identity → token
//! registry (the in-memory `state` cache *is* the registry; there is
//! no second source of truth). Callers add and remove identities and
//! the watched-token sets through the lifecycle API
//! ([`register_identity`](Self::register_identity),
//! [`unregister_identity`](Self::unregister_identity),
//! [`update_watched_tokens`](Self::update_watched_tokens)).
//!
//! The watch list is required, not an optimization: Platform's token
//! balance and info queries take explicit token ids
//! (`GetIdentityTokenBalancesRequestV0.token_ids`), and no query lists the
//! tokens an identity holds. The manager can only sync tokens a caller
//! registered through `update_watched_tokens`.
//!
//! Each pass walks every registered identity, snapshots its watched
//! token list, then sequentially:
//!
//! 1. Chunks the token list into batches of at most
//!    [`MAX_TOKENS_PER_BALANCE_BATCH`] and queries Platform once per
//!    batch via `IdentityTokenBalancesQuery` /
//!    [`TokenAmount::fetch_many`]. Sequential (no parallelism across
//!    batches or identities) — see crate-level note on SDK `!Send`
//!    futures.
//! 2. Builds a [`TokenBalanceChangeSet`] from the batch result and
//!    forwards it to the persister.
//! 3. Updates the manager's own per-identity cache row in lockstep,
//!    so callers reading [`state_for_identity`](Self::state_for_identity)
//!    after [`sync_now`](Self::sync_now) returns see fresh values.
//! 4. Stamps `last_sync_unix` for the identity.
//!
//! Per-(identity, contract) nonce fetching: the registry is keyed by
//! `(identity_id, token_id)` — it doesn't carry `contract_id` today,
//! and Platform requires a separate per-token data-contract fetch to
//! resolve it. Per the design brief, the cache field is plumbed
//! through (`IdentityTokenSyncInfo::contract_id` /
//! `identity_contract_nonce`) but the actual nonce fetch is a
//! follow-up — see the TODO inside [`IdentitySyncManager::sync_now`]
//! and the matching note on [`IdentityTokenSyncInfo::contract_id`].
//!
//! Persister wiring caveat: the manager is identity-scoped, but
//! [`PlatformWalletPersistence::store`] takes a `WalletId`. The
//! changesets written here use [`WalletId::default()`] (`[0u8; 32]`)
//! as a sentinel — token-balance persistence on the FFI / SQLite side
//! is keyed by `(identity_id, token_id)`. The sentinel names no wallet,
//! so a host resolves nothing from the wallet id on that callback path.
//!
//! Not auto-started. Call [`IdentitySyncManager::start`] once
//! identities are registered and the SDK is connected.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dpp::balances::credits::TokenAmount;
use dpp::prelude::Identifier;
use tokio::sync::RwLock;

use dash_sdk::platform::tokens::identity_token_balances::{
    IdentityTokenBalances, IdentityTokenBalancesQuery,
};
use dash_sdk::platform::FetchMany;

use dash_async::ThreadRegistry;

use crate::changeset::{PlatformWalletPersistence, TokenBalanceChangeSet};
use crate::manager::sync_loop::{start_sync_loop, Admission, SyncCoordinator, SyncLoop};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::identity::BlockTime;
use crate::wallet::platform_wallet::WalletId;

/// Default cadence for the identity-token sync loop.
///
/// Token state moves more slowly than UTXO balance — picking 60s here
/// keeps the loop quiet on idle wallets while still catching transfers
/// inside a minute. Tunable at runtime via
/// [`IdentitySyncManager::set_interval`]; this value is just the
/// startup default.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// Maximum number of token ids fetched in a single
/// `IdentityTokenBalancesQuery`.
///
/// Platform tolerates larger batches but DAPI rate-limits and proof
/// sizes start to bite past ~100 entries. Keeping this conservative
/// also keeps each round-trip's wall time bounded so the sequential
/// pass doesn't stall behind one slow request.
pub const MAX_TOKENS_PER_BALANCE_BATCH: usize = 100;

/// One row of the per-identity token cache held by
/// [`IdentitySyncManager`].
///
/// Carries the canonical balance for a `(identity_id, token_id)` pair
/// plus the contract context needed to drive token state transitions
/// originating from this identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityTokenSyncInfo {
    /// The token id this row tracks.
    pub token_id: Identifier,
    /// Data contract that owns this token. Multiple tokens issued
    /// from the same data contract share a single per-identity nonce
    /// — see [`Self::identity_contract_nonce`].
    ///
    /// Currently a placeholder (`Identifier::default()`) until token →
    /// contract resolution lands. The watch registry is keyed by
    /// token id only, and resolving the contract id requires a per-
    /// token data-contract fetch — deferred until the registry
    /// carries the field directly. The cache shape includes it now
    /// so consumers don't have to re-plumb later.
    pub contract_id: Identifier,
    /// Latest balance reported by Platform.
    pub balance: TokenAmount,
    /// `IdentityContractNonce` this identity would use for the next
    /// state transition against `contract_id`. Same value across
    /// every row in the cache that shares an `(identity_id,
    /// contract_id)`. Replicated onto each token row so the FFI
    /// mirror can stay a flat array.
    ///
    /// `0` means "not fetched yet" until contract id resolution is
    /// wired up.
    pub identity_contract_nonce: u64,
}

/// Per-identity token sync state held by [`IdentitySyncManager`].
///
/// Identity-scoped, not wallet-scoped — the manager has no wallet
/// linkage of its own; per-wallet aggregation, if needed, lives a
/// layer above.
#[derive(Debug, Clone)]
pub struct IdentityTokenSyncState {
    /// The identity these token rows belong to.
    pub identity_id: Identifier,
    /// Unix seconds at which the most recent pass for this identity
    /// completed. `0` means "no pass has completed".
    pub last_sync_unix: u64,
    /// One row per watched token for this identity.
    pub tokens: Vec<IdentityTokenSyncInfo>,
}

/// Why reading one batch of an identity's token balances failed.
#[derive(Debug, thiserror::Error)]
pub enum TokenBalanceReadError {
    /// Platform could not be queried, or its proof did not verify.
    #[error("could not read token balances from Platform")]
    Fetch(#[source] dash_sdk::Error),
}

/// Outcome of reading one batch of an identity's watched token balances.
#[derive(Debug)]
pub enum TokenBalanceBatchOutcome {
    /// Platform answered with proved balances.
    Ok {
        /// Balance per requested token; `None` means Platform proved there is none.
        balances: BTreeMap<Identifier, Option<TokenAmount>>,
        /// Platform block at which `balances` were proved.
        proved_at: BlockTime,
    },
    /// The read failed; the cached balances of `token_ids` were left unchanged.
    Err {
        /// Tokens this batch requested.
        token_ids: Vec<Identifier>,
        /// Why the read failed.
        error: TokenBalanceReadError,
    },
}

impl TokenBalanceBatchOutcome {
    /// Whether this batch was read successfully.
    pub fn is_ok(&self) -> bool {
        matches!(self, TokenBalanceBatchOutcome::Ok { .. })
    }
}

/// Outcome of syncing a single identity's watched tokens in a pass.
#[derive(Debug, Default)]
pub struct IdentityTokenSyncOutcome {
    /// One entry per balance batch, in the order the batches were read.
    pub batches: Vec<TokenBalanceBatchOutcome>,
}

impl IdentityTokenSyncOutcome {
    /// Whether every batch of this identity was read successfully.
    pub fn is_ok(&self) -> bool {
        self.batches.iter().all(TokenBalanceBatchOutcome::is_ok)
    }
}

/// Summary of one full identity-token sync pass across every registered
/// identity.
#[derive(Debug, Default)]
pub struct IdentitySyncPassSummary {
    /// Per-identity outcomes keyed by identity id. Identities with no
    /// watched tokens are not read and do not appear.
    pub identity_results: BTreeMap<Identifier, IdentityTokenSyncOutcome>,
    /// Unix seconds at which the pass completed. `0` means "no pass ran"
    /// (a concurrent pass was in flight, or sync admission was closed).
    pub sync_unix_seconds: u64,
}

impl IdentitySyncPassSummary {
    /// Whether no identity was read this pass.
    pub fn is_empty(&self) -> bool {
        self.identity_results.is_empty()
    }

    /// Whether this pass ran rather than being skipped.
    pub fn pass_ran(&self) -> bool {
        self.sync_unix_seconds != 0
    }

    /// Number of identities whose every batch was read successfully.
    pub fn success_count(&self) -> usize {
        self.identity_results.values().filter(|o| o.is_ok()).count()
    }

    /// Number of identities with at least one failed batch.
    pub fn error_count(&self) -> usize {
        self.identity_results.len() - self.success_count()
    }
}

/// Periodic per-identity token state sync coordinator.
///
/// Self-contained: drives only its own registry / cache and writes
/// balance updates through an injected
/// [`PlatformWalletPersistence`] handle. No coupling to
/// [`PlatformWallet`](crate::wallet::PlatformWallet) or
/// `WalletManager`.
///
/// `sync_now` is re-entrant-safe: if a pass is already running,
/// calling `sync_now` again returns immediately without doing any
/// work (the caller can check `is_syncing()` to distinguish).
pub struct IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
    /// SDK handle used to issue `IdentityTokenBalancesQuery` /
    /// `TokenAmount::fetch_many` from the sync loop.
    sdk: Arc<dash_sdk::Sdk>,
    /// Persister for [`TokenBalanceChangeSet`] writes. Identity-scoped
    /// changesets travel under [`WalletId::default()`] since this
    /// manager is not wallet-scoped — see crate-level docs. Generic
    /// over `P` so every `persister.store(...)` call on the hot sync
    /// loop dispatches statically.
    persister: Arc<P>,
    /// The lifecycle shared with the sibling coordinators: the
    /// registry-owned loop thread, the `is_syncing` slot, the admission
    /// gate, and the timestamp of the last completed pass across all
    /// identities (identity-level timestamps live on the per-identity
    /// rows in [`IdentitySyncManager::state`]). `sync_now` bails (after
    /// taking the slot) when the gate is closed — by a
    /// [`quiesce`](Self::quiesce) draining an in-flight pass, by a
    /// [`QuiesceGuard`] holder mutating state, or terminally once shutdown
    /// seals it — so once a drain observes `is_syncing == false` no
    /// further pass can start, giving shutdown a real "no more
    /// host-visible persister stores" barrier that cancel-only
    /// [`stop`](Self::stop) does not provide.
    sync: SyncLoop,
    /// Per-identity registry / cache. Keyed by identity id; each row
    /// carries the per-(identity, token) token rows plus the
    /// per-identity last-sync timestamp.
    ///
    /// This is *the* registry — there is no separate "watched tokens"
    /// store. Lifecycle methods
    /// ([`register_identity`](Self::register_identity),
    /// [`update_watched_tokens`](Self::update_watched_tokens),
    /// [`unregister_identity`](Self::unregister_identity)) operate on
    /// this map and the sync loop iterates it.
    state: RwLock<BTreeMap<Identifier, IdentityTokenSyncState>>,
}

impl<P> IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
    /// Construct a new manager. Pass an SDK handle (for token-balance
    /// fetches) and a persister handle (for `TokenBalanceChangeSet`
    /// writes). The registry starts empty — call
    /// [`register_identity`](Self::register_identity) before
    /// [`start`](Self::start).
    pub fn new(
        sdk: Arc<dash_sdk::Sdk>,
        persister: Arc<P>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            sdk,
            persister,
            sync: SyncLoop::new(
                WalletWorker::IdentitySync,
                registry,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
            state: RwLock::new(BTreeMap::new()),
        }
    }

    /// Add or replace the registry row for `identity_id`.
    ///
    /// Idempotent — calling with the same identity overwrites the
    /// existing row and resets `last_sync_unix` to `0`. Each distinct
    /// token in `token_ids` (a repeated id is watched once) becomes a
    /// watched row with `balance = 0`,
    /// `contract_id = Identifier::default()`,
    /// `identity_contract_nonce = 0`. The next sync pass populates
    /// real values.
    pub async fn register_identity<I>(&self, identity_id: Identifier, token_ids: I)
    where
        I: IntoIterator<Item = Identifier>,
    {
        let tokens: Vec<IdentityTokenSyncInfo> = distinct_token_ids(token_ids)
            .into_iter()
            .map(|token_id| IdentityTokenSyncInfo {
                token_id,
                contract_id: Identifier::default(),
                balance: 0,
                identity_contract_nonce: 0,
            })
            .collect();
        let mut state = self.state.write().await;
        state.insert(
            identity_id,
            IdentityTokenSyncState {
                identity_id,
                last_sync_unix: 0,
                tokens,
            },
        );
    }

    /// Remove the registry row for `identity_id`.
    ///
    /// Idempotent — a no-op if the identity isn't registered.
    pub async fn unregister_identity(&self, identity_id: &Identifier) {
        let mut state = self.state.write().await;
        state.remove(identity_id);
    }

    /// Whether `identity_id` currently has a registry row. Test-only
    /// observability for the teardown-ordering regression: a row a same-id
    /// recreation registers mid-removal must survive the old generation's
    /// id-keyed unregisters.
    #[cfg(test)]
    pub(crate) async fn is_identity_registered(&self, identity_id: &Identifier) -> bool {
        self.state.read().await.contains_key(identity_id)
    }

    /// Replace the watched-token list for an already-registered
    /// identity.
    ///
    /// Tokens that appear in both the old and new lists keep their
    /// cached balance / contract / nonce. Tokens that drop out of the
    /// new list are removed from the cache. Tokens new to the list
    /// are inserted with `balance = 0` and zero placeholders, just
    /// like [`register_identity`](Self::register_identity).
    ///
    /// If the identity isn't registered, this is a no-op — callers
    /// must call [`register_identity`](Self::register_identity)
    /// first. This is the conservative choice: silently promoting an
    /// unknown identity to a registered one would mask programmer
    /// errors at the caller (e.g. typoed identity ids that today
    /// would surface as "balance never updates", with this method
    /// promoting them they'd surface as "spurious DAPI traffic for an
    /// identity I never meant to track").
    pub async fn update_watched_tokens<I>(&self, identity_id: Identifier, token_ids: I)
    where
        I: IntoIterator<Item = Identifier>,
    {
        let new_tokens = distinct_token_ids(token_ids);
        let mut state = self.state.write().await;
        let Some(row) = state.get_mut(&identity_id) else {
            return;
        };
        // Index existing rows by token id so we can preserve balances
        // for tokens still in the new set.
        let existing: BTreeMap<Identifier, IdentityTokenSyncInfo> = row
            .tokens
            .iter()
            .map(|info| (info.token_id, *info))
            .collect();

        let merged: Vec<IdentityTokenSyncInfo> = new_tokens
            .into_iter()
            .map(|token_id| {
                existing
                    .get(&token_id)
                    .copied()
                    .unwrap_or(IdentityTokenSyncInfo {
                        token_id,
                        contract_id: Identifier::default(),
                        balance: 0,
                        identity_contract_nonce: 0,
                    })
            })
            .collect();

        row.tokens = merged;
    }

    /// Set the polling interval. Clamped to a minimum of 1s.
    ///
    /// The running loop picks this up on its next sleep.
    pub fn set_interval(&self, interval: Duration) {
        self.sync.set_interval(interval);
    }

    /// Current polling interval.
    pub fn interval(&self) -> Duration {
        self.sync.interval()
    }

    /// Whether the background loop is currently running.
    pub fn is_running(&self) -> bool {
        self.sync.is_running()
    }

    /// Whether a sync pass is in flight right now.
    pub fn is_syncing(&self) -> bool {
        self.sync.is_syncing()
    }

    /// Unix seconds of the last completed pass (across all identities),
    /// or `None` if no pass has ever completed.
    pub fn last_sync_unix_seconds(&self) -> Option<u64> {
        self.sync.last_sync_unix_seconds()
    }

    /// Per-identity last-sync timestamp.
    ///
    /// Returns `None` if the identity has never been synced (or isn't
    /// known to this manager yet).
    pub async fn last_sync_unix_for_identity(&self, identity_id: &Identifier) -> Option<u64> {
        let state = self.state.read().await;
        state
            .get(identity_id)
            .map(|s| s.last_sync_unix)
            .filter(|t| *t != 0)
    }

    /// Snapshot the cache row for a single identity, cloned out so
    /// callers don't hold the manager's read lock across their work.
    pub async fn state_for_identity(
        &self,
        identity_id: &Identifier,
    ) -> Option<IdentityTokenSyncState> {
        let state = self.state.read().await;
        state.get(identity_id).cloned()
    }

    /// Snapshot the entire per-identity cache. Cheap clone of a
    /// `BTreeMap<Identifier, IdentityTokenSyncState>` — every value
    /// itself owns a `Vec<IdentityTokenSyncInfo>`, so the clone is
    /// O(total tokens). Used by the FFI snapshot path.
    pub async fn all_state(&self) -> BTreeMap<Identifier, IdentityTokenSyncState> {
        let state = self.state.read().await;
        state.clone()
    }

    /// Best-effort registry depth for the diagnostic snapshot path.
    /// Returns the number of identities currently registered, or
    /// `None` if the registry can't be acquired without parking the
    /// thread (i.e. another writer is in flight). The diagnostic
    /// surface treats `None` as "0" so the caller never blocks.
    pub fn try_queue_depth(&self) -> Option<usize> {
        self.state.try_read().ok().map(|s| s.len())
    }

    /// Start the background sync loop. Idempotent — calling while
    /// already running is a no-op.
    ///
    /// The loop runs on a dedicated OS thread, not on a tokio worker.
    /// This is forced on us by the fact that the SDK token-fetch
    /// futures are `!Send` (the GRPC client state inside the SDK
    /// isn't `Send + Sync`), so they can't ride on `tokio::spawn`,
    /// which demands `Future: Send + 'static`. We use
    /// [`tokio::runtime::Handle::block_on`] so the future still has
    /// access to the main runtime's reactor for network I/O — only
    /// the polling thread is dedicated.
    ///
    /// The first pass runs immediately; subsequent passes fire every
    /// [`interval`](Self::interval).
    ///
    /// **Blocks briefly on restart**: the shared registry synchronously
    /// reaps a still-draining prior-generation thread, spinning up to the
    /// registry reap backstop (default 1 s) before returning. Call it from
    /// the FFI host thread, not an async task.
    pub fn start(self: Arc<Self>) {
        // The registry owns the whole lifecycle: it takes the `closing` /
        // `clearing` latches, installs the cancellation token, spawns the
        // thread, and parks any still-draining prior generation — all under
        // one slot lock, so there is no check-then-spawn gap to race. A
        // no-op if a worker is already live, or if teardown has begun.
        start_sync_loop(self, None, "identity");
    }

    /// Stop the background sync loop. No-op if not running.
    ///
    /// **Cancel-only**: requests cancellation and returns immediately. A
    /// pass already inside `sync_now` keeps running to completion,
    /// including its `persister.store(...)` fan-out. For a real "nothing
    /// is running and nothing more will be persisted" barrier — required
    /// by manager shutdown so the host can free the persister context —
    /// use [`quiesce`](Self::quiesce).
    pub fn stop(&self) {
        self.sync.cancel_loop();
    }

    /// Cancel the background loop **and wait for any in-flight sync pass
    /// to fully drain** before returning — a real quiescence barrier,
    /// unlike cancel-only [`stop`](Self::stop).
    ///
    /// After this returns, no sync pass is running and none can start
    /// until the next [`start`](Self::start) / `sync_now`, so a caller
    /// that immediately tears the manager down (and frees the host-owned
    /// persister context the FFI handed to us) cannot be raced by a pass
    /// that calls `persister.store(...)` through a now-dangling pointer.
    ///
    /// Mechanism: close the `quiescing` gate so any pass that hasn't yet
    /// taken the `is_syncing` slot bails, cancel the loop, then wait for
    /// `is_syncing` to clear. `is_syncing` is held for the whole pass
    /// including the persister fan-out (`sync_now` clears it only after
    /// every `sync_identity` / `apply_fresh_balances` store completes),
    /// so its falling edge (with the gate up) is a sound "fully drained"
    /// signal. The gate is reopened before returning so a later
    /// start/sync works normally.
    ///
    /// **Bounded** by `COORDINATOR_DRAIN_BUDGET`: returns `false` if
    /// the in-flight pass did not drain in time — see
    /// `quiesce_within` for the timeout contract.
    #[must_use = "a false return means the pass did NOT drain; the caller must fail closed"]
    pub async fn quiesce(&self) -> bool {
        self.quiesce_within(COORDINATOR_DRAIN_BUDGET).await
    }

    /// [`quiesce`](Self::quiesce) with an explicit drain budget.
    ///
    /// Returns `true` when the drain completed. Returns `false` when
    /// `is_syncing` was still held at the deadline — a wedged pass. On
    /// that path the `quiescing` gate is deliberately **left closed** so the
    /// wedged pass cannot be followed by a fresh one; the caller must
    /// treat the coordinator as non-clean. A later successful `quiesce`
    /// reopens the gate, as does [`start`](Self::start), the running
    /// loop, or a one-shot `sync_now`, once the wedged pass has released
    /// `is_syncing`.
    pub(crate) async fn quiesce_within(&self, budget: Duration) -> bool {
        // The guard drops here, reopening the gate — this is the
        // "drain only" flavor.
        self.quiesce_held_within(budget).await.is_some()
    }

    /// [`quiesce_within`](Self::quiesce_within) that **keeps sync admission
    /// shut** until the returned guard drops — the barrier a caller needs
    /// when it mutates state a pass touches right after draining.
    ///
    /// `None` means the in-flight pass did not drain within `budget`; the
    /// gate is left closed and the caller must fail closed.
    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        // One deadline for both waits: a store stalled inside the persister
        // holds the slot and the registry lock, and must not use the budget
        // twice.
        let deadline = tokio::time::Instant::now() + budget;
        let guard = self.sync.drain(|| self.stop(), budget).await;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if !self.persistence_barrier(remaining).await {
            // A store admitted before the gate closed is still running (a
            // stalled persister): report the drain as incomplete and keep
            // admission shut until that pass releases `is_syncing`.
            self.sync.latch_admission_closed();
            return None;
        }
        guard
    }

    /// [`quiesce_within`](Self::quiesce_within) that **seals** the gate:
    /// admission never reopens on this coordinator instance.
    ///
    /// Used by manager shutdown. Reopening there would let a direct
    /// `sync_now` that was already dispatched on a host thread — the FFI
    /// resolves the manager under a shared read guard, so it can be
    /// mid-flight while `destroy` runs — start a fresh pass *after* the
    /// drain concluded and fire persister / completion callbacks through
    /// a context the host has since freed.
    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        // Through `quiesce_held_within`, so the sealed drain waits out the
        // persistence barrier too.
        let guard = self.quiesce_held_within(budget).await;
        let drained = guard.is_some();
        // Seal before the guard drops so its Drop cannot reopen.
        self.sync.seal_admission();
        drop(guard);
        drained
    }

    /// Wait, at most `budget` (the quiesce's remaining time), for a result application already past its
    /// gate check. Results are applied under the `state` write lock after
    /// checking the gate, so once the gate is closed and this lock has been
    /// taken once, no pass (including one whose drain timed out) stores
    /// anything more. `false` means a store admitted earlier is still running
    /// at the deadline; the caller reports the quiesce as incomplete instead
    /// of waiting on the persister without limit.
    async fn persistence_barrier(&self, budget: Duration) -> bool {
        tokio::time::timeout(budget, self.state.write())
            .await
            .is_ok()
    }

    /// Test-only: claim the `is_syncing` slot and never release it,
    /// standing in for a pass wedged in a network / persister await.
    /// Returns `false` if the slot was already taken.
    #[cfg(test)]
    pub(crate) fn wedge_sync_slot_for_test(&self) -> bool {
        self.sync.wedge_slot_for_test()
    }

    /// Test-only: release a slot taken by
    /// [`wedge_sync_slot_for_test`](Self::wedge_sync_slot_for_test), as the
    /// wedged pass finally draining would.
    #[cfg(test)]
    pub(crate) fn release_sync_slot_for_test(&self) {
        self.sync.release_slot_for_test();
    }

    /// Test-only: seal admission as manager shutdown does, without a drain.
    #[cfg(test)]
    pub(crate) fn seal_sync_admission_for_test(&self) {
        self.sync.seal_admission();
    }

    /// Test-only: whether new sync passes are currently barred — a drain in
    /// flight, a latched timeout, or the terminal seal `shutdown` applies.
    #[cfg(test)]
    pub(crate) fn sync_admission_closed(&self) -> bool {
        self.sync.admission_closed()
    }

    /// Run one sync pass across every registered identity.
    ///
    /// If a pass is already in flight, or sync admission is closed,
    /// returns an empty summary with `sync_unix_seconds == 0` without
    /// doing any work (re-entrant safe). Per-batch read failures are
    /// logged and recorded in the summary but never abort the sweep.
    ///
    /// Iteration order: identities in `Identifier` order, batches in
    /// token-id order. Sequential — no parallelism across batches or
    /// identities — both because the SDK token-fetch futures are
    /// `!Send` (no `tokio::spawn`) and because the design brief
    /// explicitly forbids it.
    pub async fn sync_now(&self) -> IdentitySyncPassSummary {
        match self.try_sync_pass().await {
            SyncAttempt::Ran(summary) => summary,
            SyncAttempt::Busy | SyncAttempt::Closed => IdentitySyncPassSummary::default(),
        }
    }

    /// One attempt at a pass: [`SyncAttempt::Busy`] when another pass holds
    /// the slot, [`SyncAttempt::Closed`] when the quiesce gate is shut,
    /// [`SyncAttempt::Ran`], with the pass's summary, after this call ran the
    /// pass itself.
    async fn try_sync_pass(&self) -> SyncAttempt {
        // Bail without running a pass when another one holds the slot, or
        // when a `quiesce()` has closed the gate — so the drain can complete
        // and shutdown gets a true barrier (no further `persister.store(...)`
        // after quiesce returns). The permit holds `is_syncing` until it
        // drops at the end of this function, on panic unwind too, so a
        // failed pass can never wedge `quiesce()`'s drain.
        let _permit = match self.sync.admit_sweep() {
            Admission::Admitted(permit) => permit,
            Admission::Busy => return SyncAttempt::Busy,
            Admission::Closed => return SyncAttempt::Closed,
        };

        // Snapshot the per-identity watch list under a short read
        // lock and release it before any network call. We keep
        // `Vec<Identifier>` in token-id order so each batch chunk is
        // deterministic.
        let per_identity: BTreeMap<Identifier, Vec<Identifier>> = {
            let state = self.state.read().await;
            state
                .iter()
                .filter(|(_, row)| !row.tokens.is_empty())
                .map(|(iid, row)| (*iid, row.tokens.iter().map(|t| t.token_id).collect()))
                .collect()
        };

        let mut summary = IdentitySyncPassSummary::default();
        for (identity_id, token_ids) in per_identity {
            let outcome = self.sync_identity(identity_id, &token_ids).await;
            summary.identity_results.insert(identity_id, outcome);
        }

        let now = SyncLoop::unix_now();
        summary.sync_unix_seconds = now;
        self.sync.record_completed(now);
        SyncAttempt::Ran(summary)
    }

    /// [`sync_now`](Self::sync_now) for a manual caller that has just
    /// registered identities or tokens and reads the stored balances once it
    /// returns: it runs a pass of its own, waiting out any pass in flight
    /// (which may have read the watch list before the registration, and
    /// whose results may not be stored yet) and retrying when another caller
    /// takes the slot first. Returns `true` once its own pass ran, and
    /// `false` without a pass when the quiesce gate closes or when other
    /// passes keep the slot past [`COORDINATOR_DRAIN_BUDGET`] (a wedged pass
    /// must not hold the caller, and through the FFI the manager registry,
    /// indefinitely); the caller then reports that no pass ran. Timer ticks
    /// keep using `sync_now`, so they never wait.
    pub async fn sync_now_after_in_flight(&self) -> bool {
        let deadline = tokio::time::Instant::now() + COORDINATOR_DRAIN_BUDGET;
        loop {
            match self.try_sync_pass().await {
                SyncAttempt::Ran(_) => return true,
                SyncAttempt::Closed => return false,
                SyncAttempt::Busy => {
                    while self.sync.is_syncing() {
                        if self.sync.admission_closed() || tokio::time::Instant::now() >= deadline {
                            return false;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    // The slot may have freed only after the deadline passed
                    // (between two polls): do not start a pass past it.
                    if tokio::time::Instant::now() >= deadline {
                        return false;
                    }
                }
            }
        }
    }

    /// Sync a single identity's watched tokens against Platform.
    ///
    /// Splits `token_ids` into batches of at most
    /// [`MAX_TOKENS_PER_BALANCE_BATCH`], issues one
    /// `IdentityTokenBalancesQuery` per batch, builds a
    /// [`TokenBalanceChangeSet`] for the persister, and rewrites this
    /// manager's per-identity cache row.
    ///
    /// Errors are logged, reported per batch in the returned outcome, and
    /// the per-identity row is left at its previous value rather than
    /// being cleared — a transient DAPI error shouldn't drop the cached
    /// balance from under the UI.
    async fn sync_identity(
        &self,
        identity_id: Identifier,
        token_ids: &[Identifier],
    ) -> IdentityTokenSyncOutcome {
        let mut outcome = IdentityTokenSyncOutcome::default();
        if token_ids.is_empty() {
            return outcome;
        }

        // Accumulate balances across batches before touching the
        // cache or the persister — keep batch network calls unlocked.
        let mut fresh_balances: BTreeMap<Identifier, Option<TokenAmount>> = BTreeMap::new();

        for chunk in token_ids.chunks(MAX_TOKENS_PER_BALANCE_BATCH) {
            let query = IdentityTokenBalancesQuery {
                identity_id,
                token_ids: chunk.to_vec(),
            };

            // Type-annotate the call site explicitly: `fetch_many_with_metadata`
            // is generic over the response type, and the inference
            // chain through `RetrievedObjects` doesn't pick a unique
            // implementor without a hint.
            let fetched: Result<(IdentityTokenBalances, _), _> =
                TokenAmount::fetch_many_with_metadata(self.sdk.as_ref(), query, None).await;
            match fetched {
                Ok((result, metadata)) => {
                    let balances: BTreeMap<Identifier, Option<TokenAmount>> =
                        result.iter().map(|(id, b)| (*id, *b)).collect();
                    fresh_balances.extend(&balances);
                    outcome.batches.push(TokenBalanceBatchOutcome::Ok {
                        balances,
                        proved_at: BlockTime::from(metadata),
                    });
                }
                Err(e) => {
                    tracing::warn!(
                        identity_id = %identity_id,
                        chunk_len = chunk.len(),
                        error = %e,
                        "identity-sync: token balance batch failed; leaving cache untouched for this batch"
                    );
                    // Skip this batch; do not poison fresh_balances.
                    // Other batches for this identity may still
                    // succeed.
                    outcome.batches.push(TokenBalanceBatchOutcome::Err {
                        token_ids: chunk.to_vec(),
                        error: TokenBalanceReadError::Fetch(e),
                    });
                }
            }
        }

        if !fresh_balances.is_empty() {
            self.apply_fresh_balances(identity_id, fresh_balances).await;
        }
        outcome
    }

    async fn apply_fresh_balances(
        &self,
        identity_id: Identifier,
        fresh_balances: BTreeMap<Identifier, Option<TokenAmount>>,
    ) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut state = self.state.write().await;
        // A pass that outlived a quiesce (its drain timed out, or shutdown
        // sealed the gate while it was reading) stores nothing: after
        // `quiesce` returns no `persister.store(...)` may follow, or a
        // retired manager could overwrite balances its replacement wrote.
        // Checked under the write lock the quiesce barrier takes.
        if self.sync.admission_closed() {
            return;
        }
        let Some(existing_row) = state.get(&identity_id).cloned() else {
            return;
        };

        // Persist only tokens still watched now: a registration that
        // replaced the watch list while this pass was reading (for example
        // after the host deleted the token's contract) must not have a
        // stale result written back. Checked under the same write lock
        // the registration takes.
        let mut cs = TokenBalanceChangeSet::default();
        for prior in &existing_row.tokens {
            let key = (identity_id, prior.token_id);
            match fresh_balances.get(&prior.token_id) {
                Some(Some(amount)) => {
                    cs.balances.insert(key, *amount);
                }
                Some(None) => {
                    cs.removed_balances.insert(key);
                }
                None => {}
            }
        }
        if cs.balances.is_empty() && cs.removed_balances.is_empty() {
            return;
        }

        // The persister API is wallet-scoped (`store(wallet_id, ..)`)
        // but this manager is identity-scoped. Use the zero-byte
        // sentinel — the FFI / SQLite token-balance write paths key
        // their rows by `(identity_id, token_id)`. The sentinel names no
        // wallet, so a host must not resolve anything from the wallet id
        // on this changeset (the row's network, for one): it reads that
        // from the identity or from its own configuration.
        let sentinel: WalletId = WalletId::default();
        if let Err(e) = self.persister.store(sentinel, cs.into()) {
            tracing::error!(
                identity_id = %identity_id,
                error = %e,
                "identity-sync: failed to persist token balance changeset"
            );
        }

        let mut new_tokens: Vec<IdentityTokenSyncInfo> =
            Vec::with_capacity(existing_row.tokens.len());
        for prior in &existing_row.tokens {
            match fresh_balances.get(&prior.token_id) {
                Some(Some(amount)) => {
                    new_tokens.push(IdentityTokenSyncInfo {
                        balance: *amount,
                        ..*prior
                    });
                }
                // Proved absent: the persisted row was removed above, but
                // the token stays watched so a later pass sees it arrive.
                Some(None) => {
                    new_tokens.push(IdentityTokenSyncInfo {
                        balance: 0,
                        ..*prior
                    });
                }
                None => {
                    new_tokens.push(*prior);
                }
            }
        }

        state.insert(
            identity_id,
            IdentityTokenSyncState {
                identity_id,
                last_sync_unix: now,
                tokens: new_tokens,
            },
        );
    }
}

impl<P> SyncCoordinator for IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
    fn sync_loop(&self) -> &SyncLoop {
        &self.sync
    }

    async fn background_pass(&self) {
        self.sync_now().await;
    }
}

/// Outcome of one [`IdentitySyncManager`] pass attempt.
#[derive(Debug)]
enum SyncAttempt {
    /// This call held the slot and ran the pass, with what the pass read.
    Ran(IdentitySyncPassSummary),
    /// Another pass held the slot.
    Busy,
    /// The quiesce gate was shut; no pass ran.
    Closed,
}

/// `token_ids` with repeats removed, in first-seen order. A balance batch
/// with a repeated id fails proof verification as a whole, so the watch
/// list never holds one.
fn distinct_token_ids<I>(token_ids: I) -> Vec<Identifier>
where
    I: IntoIterator<Item = Identifier>,
{
    let mut seen = BTreeSet::new();
    token_ids
        .into_iter()
        .filter(|token_id| seen.insert(*token_id))
        .collect()
}

impl<P> std::fmt::Debug for IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IdentitySyncManager")
            .field("is_running", &self.is_running())
            .field("is_syncing", &self.is_syncing())
            .field("interval_secs", &self.interval().as_secs())
            .field("last_sync_unix", &self.last_sync_unix_seconds())
            .finish()
    }
}

#[cfg(test)]
mod tests;
