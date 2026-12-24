//! Periodic per-identity token state sync. The state cache is the watch registry. Register
//! identities and watch lists explicitly: Platform requires token IDs and has no query for all
//! tokens an identity holds. Call [`IdentitySyncManager::start`] after registration and SDK
//! connection.
//!
//! Each pass fetches balances in sequential batches, persists changes and updates the cache and
//! last-sync timestamps. No contract nonce is fetched: resolving each token's contract requires a
//! separate lookup. Persistence uses the zero wallet ID because token balances are keyed by
//! identity and token, not wallet. The zero ID names no wallet, so a host must not resolve anything
//! from it on this changeset (the row's network, for one): it reads that from the identity or from
//! its own configuration.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, PoisonError};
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
use crate::manager::sync_loop::{
    start_sync_loop, sync_controls, Admission, StreamTrigger, SyncCoordinator, SyncLoop,
};
use crate::manager::{QuiesceGuard, WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::identity::BlockTime;
use crate::wallet::platform_wallet::WalletId;

/// Default cadence for the identity-token sync loop.
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// Maximum number of token ids fetched in a single
/// `IdentityTokenBalancesQuery`.
pub const MAX_TOKENS_PER_BALANCE_BATCH: usize = 100;

/// One row of the per-identity token cache held by
/// [`IdentitySyncManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityTokenSyncInfo {
    /// The token id this row tracks.
    pub token_id: Identifier,
    /// Data contract that owns this token.
    pub contract_id: Identifier,
    /// Latest balance reported by Platform.
    pub balance: TokenAmount,
    /// `IdentityContractNonce` this identity would use for the next
    /// state transition against `contract_id`.
    pub identity_contract_nonce: u64,
}

/// Per-identity token sync state held by [`IdentitySyncManager`].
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

/// What the state transition watch asks of the token coordinator, whatever it persists to.
pub(crate) trait TokenReadsOnDemand: Send + Sync {
    /// The trigger of the coordinator's loop.
    fn trigger(&self) -> &StreamTrigger;

    /// [`IdentitySyncManager::mark_tokens_due`].
    fn mark_tokens_due(&self, identity_id: Identifier, changed_at: u64);
}

impl<P> TokenReadsOnDemand for IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
    fn trigger(&self) -> &StreamTrigger {
        self.sync.trigger()
    }

    fn mark_tokens_due(&self, identity_id: Identifier, changed_at: u64) {
        IdentitySyncManager::mark_tokens_due(self, identity_id, changed_at);
    }
}

/// Periodic per-identity token state sync coordinator.
pub struct IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
    sdk: Arc<dash_sdk::Sdk>,
    persister: Arc<P>,
    sync: SyncLoop,
    state: RwLock<BTreeMap<Identifier, IdentityTokenSyncState>>,
    /// The identities whose token balances a state transition match said may have changed, and
    /// the block of the latest such match, until a pass reads them proved at that block or
    /// above. Several matches of one identity make one entry, and so one read.
    tokens_due: std::sync::Mutex<BTreeMap<Identifier, u64>>,
}

impl<P> IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
    /// Construct a new manager. Pass an SDK handle (for token-balance fetches) and a persister
    /// handle (for `TokenBalanceChangeSet` writes). The registry starts empty — call
    /// [`register_identity`](Self::register_identity) before [`start`](Self::start).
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
            tokens_due: Default::default(),
        }
    }

    fn tokens_due(&self) -> std::sync::MutexGuard<'_, BTreeMap<Identifier, u64>> {
        self.tokens_due
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Ask for a read of the token balances `identity_id` watches, outside the timed pass: the
    /// caller then wakes the loop with [`StreamTrigger::wake_for_due`]. A state transition match
    /// asks, with the block it is of. A read proved below that block has not seen what the match
    /// reported and stays owed. An identity that is not registered is not marked.
    pub(crate) fn mark_tokens_due(&self, identity_id: Identifier, changed_at: u64) {
        let mut due = self.tokens_due();
        let latest = due.entry(identity_id).or_insert(changed_at);
        *latest = (*latest).max(changed_at);
    }

    #[cfg(test)]
    pub(crate) fn tokens_marked_due(&self) -> BTreeMap<Identifier, u64> {
        self.tokens_due().clone()
    }

    /// Add or replace the registry row for `identity_id`.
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
        self.tokens_due().remove(identity_id);
    }

    #[cfg(test)]
    pub(crate) async fn is_identity_registered(&self, identity_id: &Identifier) -> bool {
        self.state.read().await.contains_key(identity_id)
    }

    /// Replace the watched-token list for an already-registered
    /// identity.
    ///
    /// If the identity isn't registered, this is a no-op — callers must call
    /// [`register_identity`](Self::register_identity) first. This is the conservative choice:
    /// silently promoting an unknown identity to a registered one would mask programmer errors at
    /// the caller (e.g. typoed identity ids that today would surface as "balance never updates",
    /// with this method promoting them they'd surface as "spurious DAPI traffic for an identity I
    /// never meant to track").
    pub async fn update_watched_tokens<I>(&self, identity_id: Identifier, token_ids: I)
    where
        I: IntoIterator<Item = Identifier>,
    {
        let new_tokens = distinct_token_ids(token_ids);
        let mut state = self.state.write().await;
        let Some(row) = state.get_mut(&identity_id) else {
            return;
        };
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

    sync_controls!();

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

    /// Snapshot the entire per-identity cache.
    pub async fn all_state(&self) -> BTreeMap<Identifier, IdentityTokenSyncState> {
        let state = self.state.read().await;
        state.clone()
    }

    /// Best-effort registry depth for the diagnostic snapshot path. Returns the number of
    /// identities currently registered, or `None` if the registry can't be acquired without parking
    /// the thread (i.e. another writer is in flight). The diagnostic surface treats `None` as "0"
    /// so the caller never blocks.
    pub fn try_queue_depth(&self) -> Option<usize> {
        self.state.try_read().ok().map(|s| s.len())
    }

    /// Start the background sync loop. Idempotent — calling while
    /// already running is a no-op.
    pub fn start(self: Arc<Self>) {
        start_sync_loop(self, None, "identity");
    }

    /// Stop the background sync loop. No-op if not running.
    pub fn stop(&self) {
        self.sync.cancel_loop();
    }

    #[must_use = "None means the pass did NOT drain; the caller must fail closed"]
    pub(crate) async fn quiesce_held_within(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        // One deadline for both waits: a store stalled inside the persister
        // holds the slot and the registry lock, and must not use the budget
        // twice.
        let deadline = tokio::time::Instant::now() + budget;
        let guard = self.sync.drain(|| self.stop(), budget).await;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if !self.persistence_barrier(remaining).await {
            self.sync.latch_admission_closed();
            return None;
        }
        guard
    }

    /// [`quiesce_within`](Self::quiesce_within) that **seals** the gate:
    /// admission never reopens on this coordinator instance.
    pub(crate) async fn quiesce_sealed_within(&self, budget: Duration) -> bool {
        self.sync.seal_admission();
        self.quiesce_held_within(budget).await.is_some()
    }

    async fn persistence_barrier(&self, budget: Duration) -> bool {
        tokio::time::timeout(budget, self.state.write())
            .await
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn seal_sync_admission_for_test(&self) {
        self.sync.seal_admission();
    }

    /// Run one sync pass across every registered identity.
    ///
    /// If a pass is already in flight, or sync admission is closed, returns an empty summary with
    /// `sync_unix_seconds == 0` without doing any work (re-entrant safe). Per-batch read failures
    /// are logged and recorded in the summary but never abort the sweep.
    pub async fn sync_now(&self) -> IdentitySyncPassSummary {
        match self.try_sync_pass().await {
            SyncAttempt::Ran(summary) => summary,
            SyncAttempt::Busy | SyncAttempt::Closed => IdentitySyncPassSummary::default(),
        }
    }

    async fn try_sync_pass(&self) -> SyncAttempt {
        let _permit = match self.sync.admit_sweep() {
            Admission::Admitted(permit) => permit,
            Admission::Busy => return SyncAttempt::Busy,
            Admission::Closed => return SyncAttempt::Closed,
        };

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
            self.settle_tokens_due(&identity_id, &token_ids, &outcome)
                .await;
            summary.identity_results.insert(identity_id, outcome);
        }

        let now = SyncLoop::unix_now();
        summary.sync_unix_seconds = now;
        self.sync.record_completed(now);
        SyncAttempt::Ran(summary)
    }

    /// [`sync_now`](Self::sync_now) for a manual caller that has just registered identities or
    /// tokens and reads the stored balances once it returns: it runs a pass of its own, waiting out
    /// any pass in flight (which may have read the watch list before the registration, and whose
    /// results may not be stored yet) and retrying when another caller takes the slot first.
    /// Returns `true` once its own pass ran, and `false` without a pass when the quiesce gate
    /// closes or when other passes keep the slot past [`COORDINATOR_DRAIN_BUDGET`] (a wedged pass
    /// must not hold the caller, and through the FFI the manager registry, indefinitely); the
    /// caller then reports that no pass ran. Timer ticks keep using `sync_now`, so they never wait.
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

    /// Run only the token reads state transition matches asked for
    /// ([`Self::mark_tokens_due`]). Returns whether the pass ran: not while another pass holds
    /// the slot, which then makes them.
    pub(crate) async fn read_tokens_due_now(&self) -> bool {
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return false;
        };
        let due: Vec<Identifier> = self.tokens_due().keys().copied().collect();
        for identity_id in due {
            let token_ids: Option<Vec<Identifier>> = {
                let state = self.state.read().await;
                state
                    .get(&identity_id)
                    .map(|row| row.tokens.iter().map(|token| token.token_id).collect())
            };
            // Not registered, or watching no token: nothing is read, and nothing stays owed.
            let token_ids = token_ids.unwrap_or_default();
            let outcome = self.sync_identity(identity_id, &token_ids).await;
            self.settle_tokens_due(&identity_id, &token_ids, &outcome)
                .await;
        }
        true
    }

    /// `read` tokens of `identity_id` were read with `outcome`: a read asked for by a match is
    /// made once every batch is proved at the block of the match or above, and no token was added
    /// to the watched ones while it ran.
    async fn settle_tokens_due(
        &self,
        identity_id: &Identifier,
        read: &[Identifier],
        outcome: &IdentityTokenSyncOutcome,
    ) {
        let state = self.state.read().await;
        let covered = state
            .get(identity_id)
            .is_none_or(|row| row.tokens.iter().all(|t| read.contains(&t.token_id)));
        if !covered {
            return;
        }
        let mut due = self.tokens_due();
        let Some(changed_at) = due.get(identity_id).copied() else {
            return;
        };
        let seen = outcome.batches.iter().all(|batch| match batch {
            TokenBalanceBatchOutcome::Ok { proved_at, .. } => proved_at.height >= changed_at,
            TokenBalanceBatchOutcome::Err { .. } => false,
        });
        if seen {
            due.remove(identity_id);
        }
    }

    async fn sync_identity(
        &self,
        identity_id: Identifier,
        token_ids: &[Identifier],
    ) -> IdentityTokenSyncOutcome {
        let mut outcome = IdentityTokenSyncOutcome::default();
        if token_ids.is_empty() {
            return outcome;
        }

        let mut fresh_balances: BTreeMap<Identifier, Option<TokenAmount>> = BTreeMap::new();

        for chunk in token_ids.chunks(MAX_TOKENS_PER_BALANCE_BATCH) {
            let query = IdentityTokenBalancesQuery {
                identity_id,
                token_ids: chunk.to_vec(),
            };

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

    async fn due_pass(&self) {
        self.read_tokens_due_now().await;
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

/// `token_ids` with repeats removed, in first-seen order. A balance batch with a repeated id fails
/// proof verification as a whole, so the watch list never holds one.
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
