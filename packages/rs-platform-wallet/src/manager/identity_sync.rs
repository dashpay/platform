//! Periodic per-identity token state sync coordinator.
//!
//! Owns the identity -> watched-token registry and cache, queries Platform in
//! batches of at most [`MAX_TOKENS_PER_BALANCE_BATCH`], and persists
//! [`TokenBalanceChangeSet`]s under the sentinel [`WalletId::default()`].
//! Lifecycle and quiesce semantics are owned by [`SyncLoop`], extended with a
//! `state` write-lock persistence barrier on drain.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use dash_async::ThreadRegistry;
use dash_sdk::platform::tokens::identity_token_balances::{
    IdentityTokenBalances, IdentityTokenBalancesQuery,
};
use dash_sdk::platform::FetchMany;
use dpp::balances::credits::TokenAmount;
use dpp::prelude::Identifier;
use tokio::sync::RwLock;

use crate::changeset::{PlatformWalletPersistence, TokenBalanceChangeSet};
use crate::manager::sync_loop::{delegate_sync_loop, Admission, QuiesceGuard, SyncLoop};
use crate::manager::{WalletWorker, COORDINATOR_DRAIN_BUDGET};
use crate::wallet::identity::BlockTime;
use crate::wallet::platform_wallet::WalletId;

/// Default cadence for the identity-token sync loop (tunable via `set_interval`).
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// Maximum number of token ids fetched in a single `IdentityTokenBalancesQuery`.
pub const MAX_TOKENS_PER_BALANCE_BATCH: usize = 100;

/// One row of the per-identity token cache held by [`IdentitySyncManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityTokenSyncInfo {
    pub token_id: Identifier,
    /// Placeholder (`Identifier::default()`) until token -> contract resolution lands.
    pub contract_id: Identifier,
    pub balance: TokenAmount,
    /// `0` until contract-id resolution is wired up.
    pub identity_contract_nonce: u64,
}

/// Per-identity token sync state held by [`IdentitySyncManager`].
#[derive(Debug, Clone)]
pub struct IdentityTokenSyncState {
    pub identity_id: Identifier,
    /// Unix seconds of the most recent completed pass for this identity (`0` = never).
    pub last_sync_unix: u64,
    pub tokens: Vec<IdentityTokenSyncInfo>,
}

/// Why reading one batch of an identity's token balances failed.
#[derive(Debug, thiserror::Error)]
pub enum TokenBalanceReadError {
    #[error("could not read token balances from Platform")]
    Fetch(#[source] dash_sdk::Error),
}

/// Outcome of reading one batch of an identity's watched token balances.
#[derive(Debug)]
pub enum TokenBalanceBatchOutcome {
    Ok {
        balances: BTreeMap<Identifier, Option<TokenAmount>>,
        proved_at: BlockTime,
    },
    Err {
        token_ids: Vec<Identifier>,
        error: TokenBalanceReadError,
    },
}

impl TokenBalanceBatchOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, TokenBalanceBatchOutcome::Ok { .. })
    }
}

/// Outcome of syncing a single identity's watched tokens in a pass.
#[derive(Debug, Default)]
pub struct IdentityTokenSyncOutcome {
    pub batches: Vec<TokenBalanceBatchOutcome>,
}

impl IdentityTokenSyncOutcome {
    pub fn is_ok(&self) -> bool {
        self.batches.iter().all(TokenBalanceBatchOutcome::is_ok)
    }
}

/// Summary of one full identity-token sync pass across registered identities.
#[derive(Debug, Default)]
pub struct IdentitySyncPassSummary {
    pub identity_results: BTreeMap<Identifier, IdentityTokenSyncOutcome>,
    /// Unix seconds at pass completion (`0` means skipped).
    pub sync_unix_seconds: u64,
}

impl IdentitySyncPassSummary {
    pub fn is_empty(&self) -> bool {
        self.identity_results.is_empty()
    }

    pub fn pass_ran(&self) -> bool {
        self.sync_unix_seconds != 0
    }

    pub fn success_count(&self) -> usize {
        self.identity_results.values().filter(|o| o.is_ok()).count()
    }

    pub fn error_count(&self) -> usize {
        self.identity_results.len() - self.success_count()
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
}

impl<P> IdentitySyncManager<P>
where
    P: PlatformWalletPersistence + 'static,
{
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

    /// Add or replace the registry row for `identity_id` (deduplicating `token_ids`).
    pub async fn register_identity<I>(&self, identity_id: Identifier, token_ids: I)
    where
        I: IntoIterator<Item = Identifier>,
    {
        let tokens = distinct_token_ids(token_ids)
            .into_iter()
            .map(placeholder_token_info)
            .collect();
        self.state.write().await.insert(
            identity_id,
            IdentityTokenSyncState {
                identity_id,
                last_sync_unix: 0,
                tokens,
            },
        );
    }

    /// Remove the registry row for `identity_id` (idempotent).
    pub async fn unregister_identity(&self, identity_id: &Identifier) {
        self.state.write().await.remove(identity_id);
    }

    #[cfg(test)]
    pub(crate) async fn is_identity_registered(&self, identity_id: &Identifier) -> bool {
        self.state.read().await.contains_key(identity_id)
    }

    /// Replace the watched-token list for an already-registered identity,
    /// preserving cached balances for retained tokens. No-op if unregistered.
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
        row.tokens = new_tokens
            .into_iter()
            .map(|token_id| {
                existing
                    .get(&token_id)
                    .copied()
                    .unwrap_or_else(|| placeholder_token_info(token_id))
            })
            .collect();
    }

    pub async fn last_sync_unix_for_identity(&self, identity_id: &Identifier) -> Option<u64> {
        self.state
            .read()
            .await
            .get(identity_id)
            .map(|s| s.last_sync_unix)
            .filter(|t| *t != 0)
    }

    pub async fn state_for_identity(
        &self,
        identity_id: &Identifier,
    ) -> Option<IdentityTokenSyncState> {
        self.state.read().await.get(identity_id).cloned()
    }

    pub async fn all_state(&self) -> BTreeMap<Identifier, IdentityTokenSyncState> {
        self.state.read().await.clone()
    }

    pub fn try_queue_depth(&self) -> Option<usize> {
        self.state.try_read().ok().map(|s| s.len())
    }

    /// Single-deadline drain: wait for the slot AND acquire `state.write()`
    /// once so any in-flight `apply_fresh_balances` store finishes before
    /// quiesce returns.
    async fn drain_with_persistence_barrier(&self, budget: Duration) -> Option<QuiesceGuard<'_>> {
        let deadline = tokio::time::Instant::now() + budget;
        let guard = self.sync.drain(|| self.stop(), budget).await;
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if tokio::time::timeout(remaining, self.state.write())
            .await
            .is_err()
        {
            self.sync.latch_admission_closed();
            return None;
        }
        guard
    }

    #[cfg(test)]
    pub(crate) fn seal_sync_admission_for_test(&self) {
        self.sync.seal_admission();
    }

    /// Run one sync pass across every registered identity.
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
            summary.identity_results.insert(identity_id, outcome);
        }

        let now = SyncLoop::unix_now();
        summary.sync_unix_seconds = now;
        self.sync.record_completed(now);
        SyncAttempt::Ran(summary)
    }

    /// Wait out any in-flight pass (up to `COORDINATOR_DRAIN_BUDGET`) and run a
    /// fresh pass of our own; returns `false` if admission closes or the budget
    /// expires.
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
                    if tokio::time::Instant::now() >= deadline {
                        return false;
                    }
                }
            }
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
        let now = SyncLoop::unix_now();
        let mut state = self.state.write().await;
        // Checked under `state.write()` so a pass outliving a quiesce never stores.
        if self.sync.admission_closed() {
            return;
        }
        let Some(existing_row) = state.get(&identity_id).cloned() else {
            return;
        };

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

        if let Err(e) = self.persister.store(WalletId::default(), cs.into()) {
            tracing::error!(
                identity_id = %identity_id,
                error = %e,
                "identity-sync: failed to persist token balance changeset"
            );
        }

        let new_tokens = existing_row
            .tokens
            .iter()
            .map(|prior| match fresh_balances.get(&prior.token_id) {
                Some(Some(amount)) => IdentityTokenSyncInfo {
                    balance: *amount,
                    ..*prior
                },
                Some(None) => IdentityTokenSyncInfo {
                    balance: 0,
                    ..*prior
                },
                None => *prior,
            })
            .collect();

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

delegate_sync_loop! {
    IdentitySyncManager<P: PlatformWalletPersistence + 'static>,
    label: "identity",
    stack_size: None,
    background_pass: |this| this.sync_now().await,
    quiesce_held_within: |this, budget| this.drain_with_persistence_barrier(budget).await,
}

#[derive(Debug)]
enum SyncAttempt {
    Ran(IdentitySyncPassSummary),
    Busy,
    Closed,
}

fn placeholder_token_info(token_id: Identifier) -> IdentityTokenSyncInfo {
    IdentityTokenSyncInfo {
        token_id,
        contract_id: Identifier::default(),
        balance: 0,
        identity_contract_nonce: 0,
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::doubles::mock_testnet_sdk;
    use crate::test_support::persisters::RecordingPersister;

    const PROVED_HEIGHT: u64 = 4_242;
    const PROVED_TIME_MS: u64 = 1_750_000_000_000;

    fn make_manager() -> (
        Arc<IdentitySyncManager<RecordingPersister>>,
        Arc<RecordingPersister>,
        Arc<ThreadRegistry<WalletWorker>>,
    ) {
        let sdk = Arc::new(mock_testnet_sdk());
        let persister = Arc::new(RecordingPersister::new());
        let registry = ThreadRegistry::<WalletWorker>::new();
        (
            Arc::new(IdentitySyncManager::new(
                sdk,
                Arc::clone(&persister),
                Arc::clone(&registry),
            )),
            persister,
            registry,
        )
    }

    async fn make_answering_manager(
        answers: Vec<(IdentityTokenBalancesQuery, IdentityTokenBalances)>,
    ) -> (
        Arc<IdentitySyncManager<RecordingPersister>>,
        Arc<RecordingPersister>,
    ) {
        let mut sdk = mock_testnet_sdk();
        let mut mock = sdk.mock();
        mock.set_response_height(PROVED_HEIGHT)
            .set_response_time_ms(PROVED_TIME_MS);
        for (query, balances) in answers {
            mock.expect_fetch_many::<Identifier, TokenAmount, _, IdentityTokenBalances>(
                query,
                Some(balances),
            )
            .await
            .expect("token balances expectation");
        }
        drop(mock);
        let persister = Arc::new(RecordingPersister::new());
        (
            Arc::new(IdentitySyncManager::new(
                Arc::new(sdk),
                Arc::clone(&persister),
                ThreadRegistry::<WalletWorker>::new(),
            )),
            persister,
        )
    }

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    async fn token_ids(
        mgr: &IdentitySyncManager<RecordingPersister>,
        identity: &Identifier,
    ) -> Vec<Identifier> {
        mgr.state_for_identity(identity)
            .await
            .unwrap()
            .tokens
            .iter()
            .map(|t| t.token_id)
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_wire_sync_loop_start_stop_and_quiesce() {
        let (mgr, _persister, registry) = make_manager();
        let guard = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("idle drain");
        assert!(!mgr.sync_now().await.pass_ran());
        drop(guard);

        let empty = mgr.sync_now().await;
        assert!(empty.pass_ran() && empty.is_empty());
        Arc::clone(&mgr).start();
        assert!(mgr.is_running());
        assert!(mgr.quiesce().await);
        assert!(registry.shutdown().await.all_clean());
    }

    #[tokio::test]
    async fn register_read_update_dedup_and_unregister_identity_state() {
        let (mgr, persister, _) = make_manager();
        let (id_a, id_b, unknown) = (id(1), id(2), id(99));
        let (token_x, token_y, token_z) = (id(10), id(11), id(12));

        mgr.register_identity(id_a, [token_x, token_y, token_x])
            .await;
        mgr.register_identity(id_b, [token_x]).await;

        let row_a = mgr.state_for_identity(&id_a).await.unwrap();
        assert_eq!((row_a.identity_id, row_a.last_sync_unix), (id_a, 0));
        assert_eq!(token_ids(&mgr, &id_a).await, vec![token_x, token_y]);
        assert!(row_a.tokens.iter().all(|t| t.balance == 0
            && t.contract_id == Identifier::default()
            && t.identity_contract_nonce == 0));
        assert_eq!(mgr.last_sync_unix_for_identity(&id_a).await, None);
        assert!(mgr.state_for_identity(&unknown).await.is_none());
        assert_eq!(mgr.last_sync_unix_for_identity(&unknown).await, None);
        let all = mgr.all_state().await;
        assert_eq!(all.len(), 2);
        assert!(all.contains_key(&id_a) && all.contains_key(&id_b));

        // Update watched tokens preserves state for kept tokens and dedups.
        {
            let mut state = mgr.state.write().await;
            for info in &mut state.get_mut(&id_a).unwrap().tokens {
                if info.token_id == token_x {
                    info.balance = 12_345;
                    info.identity_contract_nonce = 7;
                }
            }
        }
        mgr.update_watched_tokens(id_a, [token_x, token_z, token_z])
            .await;
        let by_id: BTreeMap<_, _> = mgr
            .state_for_identity(&id_a)
            .await
            .unwrap()
            .tokens
            .into_iter()
            .map(|t| (t.token_id, t))
            .collect();
        assert_eq!(
            (
                by_id.len(),
                by_id[&token_x].balance,
                by_id[&token_x].identity_contract_nonce
            ),
            (2, 12_345, 7)
        );
        assert!(!by_id.contains_key(&token_y) && by_id[&token_z].balance == 0);
        mgr.update_watched_tokens(unknown, [token_x]).await;
        assert!(mgr.state_for_identity(&unknown).await.is_none());

        // Re-register replaces watched set; stale token results are ignored; unregister is idempotent.
        mgr.register_identity(id_a, [token_y]).await;
        assert_eq!(token_ids(&mgr, &id_a).await, vec![token_y]);
        mgr.apply_fresh_balances(id_a, BTreeMap::from([(token_x, Some(5u64))]))
            .await;
        assert!(persister.stored().is_empty());
        assert_eq!(
            mgr.state_for_identity(&id_a).await.unwrap().tokens[0].balance,
            0
        );

        mgr.unregister_identity(&id_a).await;
        assert!(mgr.state_for_identity(&id_a).await.is_none());
        mgr.unregister_identity(&id_a).await;
        mgr.unregister_identity(&unknown).await;
        mgr.apply_fresh_balances(id_a, BTreeMap::from([(token_y, Some(5u64))]))
            .await;
        assert!(persister.stored().is_empty());
    }

    #[tokio::test]
    async fn should_report_proved_balances_and_block_for_each_identity_read() {
        let id_a = Identifier::from([1u8; 32]);
        let token_x = Identifier::from([10u8; 32]);
        let token_y = Identifier::from([11u8; 32]);
        let query = IdentityTokenBalancesQuery {
            identity_id: id_a,
            token_ids: vec![token_x, token_y],
        };
        let answer: IdentityTokenBalances = [(token_x, Some(7u64)), (token_y, None)]
            .into_iter()
            .collect();
        let (mgr, _persister) = make_answering_manager(vec![(query, answer)]).await;
        mgr.register_identity(id_a, [token_x, token_y]).await;

        let summary = mgr.sync_now().await;
        assert!(summary.pass_ran());
        assert_eq!(summary.success_count(), 1);
        assert_eq!(summary.error_count(), 0);
        let outcome = &summary.identity_results[&id_a];
        assert!(outcome.is_ok());
        match outcome.batches.as_slice() {
            [TokenBalanceBatchOutcome::Ok {
                balances,
                proved_at,
            }] => {
                assert_eq!(balances.get(&token_x), Some(&Some(7)));
                assert_eq!(balances.get(&token_y), Some(&None));
                assert_eq!(*proved_at, BlockTime::new(PROVED_HEIGHT, 0, PROVED_TIME_MS));
            }
            other => panic!("expected one proved batch, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn should_report_typed_failure_for_identity_whose_read_fails() {
        let id_a = Identifier::from([1u8; 32]);
        let id_b = Identifier::from([2u8; 32]);
        let token_x = Identifier::from([10u8; 32]);
        let query_a = IdentityTokenBalancesQuery {
            identity_id: id_a,
            token_ids: vec![token_x],
        };
        let answer: IdentityTokenBalances = [(token_x, Some(3u64))].into_iter().collect();
        let (mgr, _persister) = make_answering_manager(vec![(query_a, answer)]).await;
        mgr.register_identity(id_a, [token_x]).await;
        mgr.register_identity(id_b, [token_x]).await;

        let summary = mgr.sync_now().await;
        assert!(summary.pass_ran());
        assert_eq!(summary.success_count(), 1);
        assert_eq!(summary.error_count(), 1);
        assert!(summary.identity_results[&id_a].is_ok());
        let failed = &summary.identity_results[&id_b];
        assert!(!failed.is_ok());
        match failed.batches.as_slice() {
            [TokenBalanceBatchOutcome::Err {
                token_ids,
                error: TokenBalanceReadError::Fetch(_),
            }] => assert_eq!(token_ids, &vec![token_x]),
            other => panic!("expected one failed batch, got {other:?}"),
        }
        let row_b = mgr.state_for_identity(&id_b).await.unwrap();
        assert_eq!(row_b.last_sync_unix, 0);
        assert_eq!(row_b.tokens[0].balance, 0);
    }

    #[tokio::test]
    async fn should_report_each_batch_when_one_batch_of_an_identity_fails() {
        let id_a = Identifier::from([1u8; 32]);
        let tokens: Vec<Identifier> = (0..=MAX_TOKENS_PER_BALANCE_BATCH)
            .map(|i| {
                let mut bytes = [0u8; 32];
                bytes[..8].copy_from_slice(&(i as u64).to_be_bytes());
                Identifier::from(bytes)
            })
            .collect();
        let (first, rest) = tokens.split_at(MAX_TOKENS_PER_BALANCE_BATCH);
        let query = IdentityTokenBalancesQuery {
            identity_id: id_a,
            token_ids: first.to_vec(),
        };
        let answer: IdentityTokenBalances = first.iter().map(|t| (*t, Some(1u64))).collect();
        let (mgr, _persister) = make_answering_manager(vec![(query, answer)]).await;
        mgr.register_identity(id_a, tokens.clone()).await;

        let summary = mgr.sync_now().await;
        let outcome = &summary.identity_results[&id_a];
        assert!(!outcome.is_ok());
        assert_eq!(summary.error_count(), 1);
        match outcome.batches.as_slice() {
            [TokenBalanceBatchOutcome::Ok { balances, .. }, TokenBalanceBatchOutcome::Err { token_ids, .. }] =>
            {
                assert_eq!(balances.len(), MAX_TOKENS_PER_BALANCE_BATCH);
                assert_eq!(token_ids.as_slice(), rest);
            }
            other => panic!("expected proved then failed batch, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn should_not_persist_after_seal_and_should_keep_watching_absent_tokens() {
        let (mgr, persister, _) = make_manager();
        let (id_a, token_x, token_y) = (id(1), id(10), id(11));
        mgr.register_identity(id_a, [token_x, token_y]).await;

        mgr.apply_fresh_balances(
            id_a,
            BTreeMap::from([(token_x, None), (token_y, Some(5u64))]),
        )
        .await;
        assert_eq!(persister.stored().len(), 1);
        let by_id: BTreeMap<_, _> = mgr
            .state_for_identity(&id_a)
            .await
            .unwrap()
            .tokens
            .into_iter()
            .map(|t| (t.token_id, t.balance))
            .collect();
        assert_eq!((by_id[&token_x], by_id[&token_y]), (0, 5));

        mgr.apply_fresh_balances(id_a, BTreeMap::from([(token_x, Some(7u64))]))
            .await;
        assert_eq!(
            mgr.state_for_identity(&id_a)
                .await
                .unwrap()
                .tokens
                .iter()
                .find(|t| t.token_id == token_x)
                .unwrap()
                .balance,
            7
        );

        let before = persister.stored().len();
        assert!(mgr.wedge_sync_slot_for_test());
        assert!(!mgr.quiesce_sealed_within(Duration::from_millis(50)).await);
        mgr.apply_fresh_balances(id_a, BTreeMap::from([(token_x, Some(99u64))]))
            .await;
        assert_eq!(persister.stored().len(), before);
        mgr.release_sync_slot_for_test();
    }

    #[tokio::test(start_paused = true)]
    async fn quiesce_timeout_while_store_stalled_stays_within_one_budget() {
        let (mgr, _, _) = make_manager();
        let stalled_store = mgr.state.write().await;
        assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
        assert!(mgr.sync_admission_closed());

        assert!(mgr.wedge_sync_slot_for_test());
        let started = tokio::time::Instant::now();
        assert!(!mgr.quiesce_within(Duration::from_millis(100)).await);
        assert!(started.elapsed() < Duration::from_millis(180));
        drop(stalled_store);
        mgr.release_sync_slot_for_test();
    }

    #[tokio::test]
    async fn should_run_manual_pass_after_in_flight_and_retry_contention() {
        let (mgr, _, _) = make_manager();
        assert!(mgr.wedge_sync_slot_for_test());
        let other = {
            let mgr = Arc::clone(&mgr);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(40)).await;
                mgr.release_sync_slot_for_test();
                assert!(mgr.wedge_sync_slot_for_test());
                tokio::time::sleep(Duration::from_millis(60)).await;
                mgr.release_sync_slot_for_test();
            })
        };

        assert!(matches!(mgr.try_sync_pass().await, SyncAttempt::Busy));
        assert!(mgr.sync_now_after_in_flight().await);
        other.await.unwrap();
        assert!(mgr.last_sync_unix_seconds().is_some() && !mgr.is_syncing());
    }

    #[tokio::test(start_paused = true)]
    async fn should_abort_manual_wait_on_gate_close_or_budget_expiry() {
        let (mgr, _, _) = make_manager();
        assert!(mgr.wedge_sync_slot_for_test());
        let started = tokio::time::Instant::now();
        let closer = {
            let mgr = Arc::clone(&mgr);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                mgr.seal_sync_admission_for_test();
            })
        };
        assert!(!mgr.sync_now_after_in_flight().await);
        closer.await.unwrap();
        assert!(started.elapsed() < COORDINATOR_DRAIN_BUDGET / 2);
        mgr.release_sync_slot_for_test();

        let (mgr2, _, _) = make_manager();
        assert!(mgr2.wedge_sync_slot_for_test());
        let releaser = {
            let mgr = Arc::clone(&mgr2);
            tokio::spawn(async move {
                tokio::time::sleep(COORDINATOR_DRAIN_BUDGET - Duration::from_millis(10)).await;
                mgr.release_sync_slot_for_test();
            })
        };
        assert!(!mgr2.sync_now_after_in_flight().await);
        releaser.await.unwrap();
        assert!(mgr2.last_sync_unix_seconds().is_none());
    }
}
